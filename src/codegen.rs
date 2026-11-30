use std::fmt::Write;

use crate::ast::*;
use crate::error::{Error, Result};
use crate::types::{promote, usual_arith, Type};

pub struct CodeGen<'a> {
    prog: &'a Program,
    out: String,
    depth: usize,
    label_id: usize,
    strings: Vec<(String, Vec<u8>)>,
    func_name: String,
    ret_label: String,
    return_ty: Type,
    break_stack: Vec<String>,
    continue_stack: Vec<String>,
    switches: Vec<SwitchCtx>,
}

struct SwitchCtx {
    labels: Vec<String>,
    default: String,
    idx: usize,
}

impl<'a> CodeGen<'a> {
    pub fn generate(prog: &'a Program) -> Result<String> {
        let mut cg = CodeGen {
            prog,
            out: String::new(),
            depth: 0,
            label_id: 0,
            strings: Vec::new(),
            func_name: String::new(),
            ret_label: String::new(),
            return_ty: Type::Void,
            break_stack: Vec::new(),
            continue_stack: Vec::new(),
            switches: Vec::new(),
        };
        cg.emit_globals()?;
        for f in &prog.functions {
            cg.gen_function(f)?;
        }
        cg.emit_strings();
        cg.out.push_str(".section .note.GNU-stack,\"\",@progbits\n");
        Ok(cg.out)
    }

    fn emit(&mut self, s: &str) {
        self.out.push_str(s);
        self.out.push('\n');
    }

    fn fresh(&mut self) -> String {
        let n = self.label_id;
        self.label_id += 1;
        format!(".L.rcc.{}", n)
    }

    fn string_label(&mut self, bytes: &[u8]) -> String {
        let n = self.strings.len();
        let label = format!(".L.str.{}", n);
        self.strings.push((label.clone(), bytes.to_vec()));
        label
    }

    fn emit_strings(&mut self) {
        if self.strings.is_empty() {
            return;
        }
        self.emit(".section .rodata");
        let strings = std::mem::take(&mut self.strings);
        for (label, bytes) in strings {
            self.emit(&format!("{}:", label));
            let mut line = String::from(".byte ");
            for (i, b) in bytes.iter().chain(std::iter::once(&0u8)).enumerate() {
                if i > 0 {
                    line.push(',');
                }
                let _ = write!(line, "{}", b);
            }
            self.emit(&line);
        }
    }

    fn emit_globals(&mut self) -> Result<()> {
        for g in &self.prog.globals {
            let obj = &self.prog.objs[g.obj];
            if !obj.is_definition {
                continue;
            }
            let size = obj.ty.size_of(&self.prog.ctx).max(1);
            let align = obj.ty.align_of(&self.prog.ctx).max(1);
            if g.init.is_none() {
                self.emit(".bss");
            } else {
                self.emit(".data");
            }
            if !obj.is_static {
                self.emit(&format!(".globl {}", obj.name));
            }
            self.emit(&format!(".type {}, @object", obj.name));
            self.emit(&format!(".size {}, {}", obj.name, size));
            self.emit(&format!(".balign {}", align));
            self.emit(&format!("{}:", obj.name));
            match &g.init {
                None => {
                    self.emit(&format!(".zero {}", size));
                }
                Some(init) => {
                    let emitted = self.emit_global_init(&obj.ty, init)?;
                    if emitted < size {
                        self.emit(&format!(".zero {}", size - emitted));
                    }
                }
            }
        }
        Ok(())
    }

    fn emit_global_init(&mut self, ty: &Type, init: &Init) -> Result<usize> {
        let total = ty.size_of(&self.prog.ctx);
        match init {
            Init::Expr(e) => {
                if ty.is_struct_or_union() {
                    return Err(Error::plain(
                        "non-constant struct/union global initializer is not supported",
                    ));
                }
                let cv = self.eval_cv(e)?;
                self.emit_scalar(ty, &cv)?;
                Ok(total)
            }
            Init::Str(bytes) => {
                let (elem, n) = match ty {
                    Type::Array(elem, n) => (elem.as_ref(), *n),
                    _ => return Err(Error::plain("string initializer for non-array")),
                };
                if !matches!(elem, Type::Char | Type::UChar) {
                    return Err(Error::plain("string initializer for non-char array"));
                }
                if bytes.len() + 1 > n {
                    return Err(Error::plain("string literal is too long for array"));
                }
                self.emit_bytes(bytes);
                self.emit(".byte 0");
                Ok(bytes.len() + 1)
            }
            Init::List(list) => match ty {
                Type::Array(elem, n) => {
                    let es = elem.size_of(&self.prog.ctx);
                    let mut used = 0usize;
                    for (i, item) in list.iter().enumerate() {
                        if i >= *n && *n != 0 {
                            break;
                        }
                        let wrote = self.emit_global_init(elem, item)?;
                        if wrote < es {
                            self.emit(&format!(".zero {}", es - wrote));
                        }
                        used += es;
                    }
                    let all = es * *n;
                    if used < all {
                        self.emit(&format!(".zero {}", all - used));
                        used = all;
                    }
                    Ok(used)
                }
                Type::Struct(id) | Type::Union(id) => {
                    let is_union = matches!(ty, Type::Union(_));
                    let members = self.prog.ctx.structs[*id].members.clone();
                    let mut used = 0usize;
                    let limit = if is_union { 1 } else { members.len() };
                    for (i, item) in list.iter().enumerate() {
                        if i >= limit {
                            break;
                        }
                        let m = &members[i];
                        if m.offset > used {
                            self.emit(&format!(".zero {}", m.offset - used));
                            used = m.offset;
                        }
                        let wrote = self.emit_global_init(&m.ty, item)?;
                        if wrote < m.ty.size_of(&self.prog.ctx) {
                            let pad = m.ty.size_of(&self.prog.ctx) - wrote;
                            self.emit(&format!(".zero {}", pad));
                            used += wrote + pad;
                        } else {
                            used += wrote;
                        }
                    }
                    if used < total {
                        self.emit(&format!(".zero {}", total - used));
                        used = total;
                    }
                    Ok(used)
                }
                _ => {
                    if list.len() != 1 {
                        return Err(Error::plain("invalid scalar initializer"));
                    }
                    self.emit_global_init(ty, &list[0])
                }
            },
        }
    }

    fn emit_scalar(&mut self, ty: &Type, cv: &CV) -> Result<()> {
        let size = ty.size_of(&self.prog.ctx);
        let dir = match size {
            1 => ".byte",
            2 => ".short",
            4 => ".long",
            8 => ".quad",
            _ => return Err(Error::plain("invalid scalar initializer size")),
        };
        match cv {
            CV::Int(v) => self.emit(&format!("{} {}", dir, v)),
            CV::Addr(sym, off) => {
                if size != 8 {
                    return Err(Error::plain("address initializer requires 64-bit type"));
                }
                if *off == 0 {
                    self.emit(&format!(".quad {}", sym));
                } else {
                    self.emit(&format!(".quad {}{:+}", sym, off));
                }
            }
        }
        Ok(())
    }

    fn emit_bytes(&mut self, bytes: &[u8]) {
        for chunk in bytes.chunks(16) {
            let mut line = String::from(".byte ");
            for (i, b) in chunk.iter().enumerate() {
                if i > 0 {
                    line.push(',');
                }
                let _ = write!(line, "{}", b);
            }
            self.emit(&line);
        }
    }

    fn gen_function(&mut self, f: &Function) -> Result<()> {
        let obj = &self.prog.objs[f.obj];
        self.func_name = obj.name.clone();
        self.ret_label = format!(".L.return.{}", sanitize(&obj.name));
        self.return_ty = f.ret_ty.clone();
        self.depth = 0;

        self.emit(".text");
        if !obj.is_static {
            self.emit(&format!(".globl {}", obj.name));
        }
        self.emit(&format!(".type {}, @function", obj.name));
        self.emit(&format!("{}:", obj.name));
        self.emit("pushq %rbp");
        self.emit("movq %rsp, %rbp");
        if f.frame_size > 0 {
            self.emit(&format!("subq ${}, %rsp", f.frame_size));
        }

        for (i, &pid) in f.params.iter().enumerate() {
            let p = &self.prog.objs[pid];
            let addr = format!("{}(%rbp)", p.offset);
            if i < 6 {
                let reg = arg_reg(i, p.ty.size_of(&self.prog.ctx));
                let ins = store_ins(&p.ty);
                self.emit(&format!("{} {}, {}", ins, reg, addr));
            } else {
                let off = 16 + (i - 6) * 8;
                self.emit(&format!("movq {}(%rbp), %rax", off));
                let ins = store_ins(&p.ty);
                self.emit(&format!("{} %{}, {}", ins, rax_name(&p.ty), addr));
            }
        }

        self.gen_stmt(&f.body)?;

        self.emit("xorl %eax, %eax");
        self.emit(&format!("{}:", self.ret_label));
        self.emit("leave");
        self.emit("ret");
        self.emit(&format!(".size {}, .-{}", obj.name, obj.name));
        Ok(())
    }

    fn gen_stmt(&mut self, s: &Stmt) -> Result<()> {
        match s {
            Stmt::Null => {}
            Stmt::Expr(e) => {
                self.gen_expr(e)?;
            }
            Stmt::Block(stmts) => {
                for st in stmts {
                    self.gen_stmt(st)?;
                }
            }
            Stmt::Init { obj, init } => {
                let o = &self.prog.objs[*obj];
                self.gen_local_init(o, init)?;
            }
            Stmt::Return(e) => {
                if let Some(e) = e {
                    self.gen_expr(e)?;
                    self.convert_to(&self.return_ty.clone());
                }
                self.emit(&format!("jmp {}", self.ret_label));
            }
            Stmt::If { cond, then, els } => {
                let else_l = self.fresh();
                let end_l = self.fresh();
                self.gen_expr(cond)?;
                self.emit("cmpq $0, %rax");
                self.emit(&format!("je {}", else_l));
                self.gen_stmt(then)?;
                self.emit(&format!("jmp {}", end_l));
                self.emit(&format!("{}:", else_l));
                if let Some(els) = els {
                    self.gen_stmt(els)?;
                }
                self.emit(&format!("{}:", end_l));
            }
            Stmt::While { cond, body } => {
                let start = self.fresh();
                let end = self.fresh();
                self.emit(&format!("{}:", start));
                self.gen_expr(cond)?;
                self.emit("cmpq $0, %rax");
                self.emit(&format!("je {}", end));
                self.break_stack.push(end.clone());
                self.continue_stack.push(start.clone());
                self.gen_stmt(body)?;
                self.continue_stack.pop();
                self.break_stack.pop();
                self.emit(&format!("jmp {}", start));
                self.emit(&format!("{}:", end));
            }
            Stmt::DoWhile { body, cond } => {
                let start = self.fresh();
                let cont = self.fresh();
                let end = self.fresh();
                self.emit(&format!("{}:", start));
                self.break_stack.push(end.clone());
                self.continue_stack.push(cont.clone());
                self.gen_stmt(body)?;
                self.continue_stack.pop();
                self.break_stack.pop();
                self.emit(&format!("{}:", cont));
                self.gen_expr(cond)?;
                self.emit("cmpq $0, %rax");
                self.emit(&format!("jne {}", start));
                self.emit(&format!("{}:", end));
            }
            Stmt::For {
                init,
                cond,
                inc,
                body,
            } => {
                for st in init {
                    self.gen_stmt(st)?;
                }
                let start = self.fresh();
                let cont = self.fresh();
                let end = self.fresh();
                self.emit(&format!("{}:", start));
                if let Some(cond) = cond {
                    self.gen_expr(cond)?;
                    self.emit("cmpq $0, %rax");
                    self.emit(&format!("je {}", end));
                }
                self.break_stack.push(end.clone());
                self.continue_stack.push(cont.clone());
                self.gen_stmt(body)?;
                self.continue_stack.pop();
                self.break_stack.pop();
                self.emit(&format!("{}:", cont));
                if let Some(inc) = inc {
                    self.gen_expr(inc)?;
                }
                self.emit(&format!("jmp {}", start));
                self.emit(&format!("{}:", end));
            }
            Stmt::Switch { cond, body } => {
                let mut cases = Vec::new();
                let mut default = None;
                self.collect_cases(body, &mut cases, &mut default)?;
                let end = self.fresh();
                let def = default.unwrap_or_else(|| end.clone());
                self.gen_expr(cond)?;
                for (val, lab) in &cases {
                    self.emit_mov_imm(*val, "%rdi");
                    self.emit("cmpq %rdi, %rax");
                    self.emit(&format!("je {}", lab));
                }
                self.emit(&format!("jmp {}", def));
                let labels = cases.iter().map(|(_, l)| l.clone()).collect();
                self.switches.push(SwitchCtx {
                    labels,
                    default: def,
                    idx: 0,
                });
                self.break_stack.push(end.clone());
                self.gen_stmt(body)?;
                self.break_stack.pop();
                self.switches.pop();
                self.emit(&format!("{}:", end));
            }
            Stmt::Case { body, .. } => {
                let lab = {
                    let ctx = self
                        .switches
                        .last_mut()
                        .ok_or_else(|| Error::plain("case label outside switch"))?;
                    let l = ctx
                        .labels
                        .get(ctx.idx)
                        .cloned()
                        .ok_or_else(|| Error::plain("internal: case label mismatch"))?;
                    ctx.idx += 1;
                    l
                };
                self.emit(&format!("{}:", lab));
                self.gen_stmt(body)?;
            }
            Stmt::Default { body } => {
                let lab = self
                    .switches
                    .last()
                    .ok_or_else(|| Error::plain("default label outside switch"))?
                    .default
                    .clone();
                self.emit(&format!("{}:", lab));
                self.gen_stmt(body)?;
            }
            Stmt::Break => {
                let lab = self
                    .break_stack
                    .last()
                    .ok_or_else(|| Error::plain("break outside loop or switch"))?
                    .clone();
                self.emit(&format!("jmp {}", lab));
            }
            Stmt::Continue => {
                let lab = self
                    .continue_stack
                    .last()
                    .ok_or_else(|| Error::plain("continue outside loop"))?
                    .clone();
                self.emit(&format!("jmp {}", lab));
            }
            Stmt::Goto(name) => {
                self.emit(&format!("jmp .L.{}.{}", sanitize(&self.func_name), name));
            }
            Stmt::Label(name, body) => {
                self.emit(&format!(".L.{}.{}:", sanitize(&self.func_name), name));
                self.gen_stmt(body)?;
            }
        }
        Ok(())
    }

    fn collect_cases(
        &mut self,
        s: &Stmt,
        cases: &mut Vec<(i64, String)>,
        default: &mut Option<String>,
    ) -> Result<()> {
        match s {
            Stmt::Case { value, body } => {
                let l = self.fresh();
                cases.push((*value, l));
                self.collect_cases(body, cases, default)?;
            }
            Stmt::Default { body } => {
                if default.is_some() {
                    return Err(Error::plain("multiple default labels in one switch"));
                }
                let l = self.fresh();
                *default = Some(l);
                self.collect_cases(body, cases, default)?;
            }
            Stmt::Switch { .. } => {}
            Stmt::Block(stmts) => {
                for st in stmts {
                    self.collect_cases(st, cases, default)?;
                }
            }
            Stmt::If { then, els, .. } => {
                self.collect_cases(then, cases, default)?;
                if let Some(els) = els {
                    self.collect_cases(els, cases, default)?;
                }
            }
            Stmt::While { body, .. } | Stmt::DoWhile { body, .. } => {
                self.collect_cases(body, cases, default)?;
            }
            Stmt::For { body, .. } => {
                self.collect_cases(body, cases, default)?;
            }
            Stmt::Label(_, body) => {
                self.collect_cases(body, cases, default)?;
            }
            _ => {}
        }
        Ok(())
    }

    fn gen_local_init(&mut self, obj: &Obj, init: &Init) -> Result<()> {
        let off = obj.offset;
        match init {
            Init::Expr(e) => {
                if obj.ty.is_struct_or_union() {
                    self.gen_addr(e)?;
                    self.emit("movq %rax, %rsi");
                    self.emit(&format!("leaq {}(%rbp), %rdi", off));
                    self.emit(&format!("movq ${}, %rcx", obj.ty.size_of(&self.prog.ctx)));
                    self.emit("rep movsb");
                } else {
                    self.gen_expr(e)?;
                    self.convert_to(&obj.ty);
                    self.store_direct(&obj.ty, &format!("{}(%rbp)", off));
                }
            }
            Init::Str(bytes) => {
                let size = obj.ty.size_of(&self.prog.ctx);
                self.emit_zero(off, size);
                for (i, b) in bytes.iter().enumerate() {
                    if i < size {
                        self.emit(&format!("movb ${}, {}(%rbp)", b, off + i as i64));
                    }
                }
            }
            Init::List(list) => {
                let size = obj.ty.size_of(&self.prog.ctx);
                self.emit_zero(off, size);
                self.init_at(&obj.ty, init, off)?;
                let _ = list;
            }
        }
        Ok(())
    }

    fn init_at(&mut self, ty: &Type, init: &Init, off: i64) -> Result<()> {
        match init {
            Init::Expr(e) => {
                if ty.is_struct_or_union() {
                    self.gen_addr(e)?;
                    self.emit("movq %rax, %rsi");
                    self.emit(&format!("leaq {}(%rbp), %rdi", off));
                    self.emit(&format!("movq ${}, %rcx", ty.size_of(&self.prog.ctx)));
                    self.emit("rep movsb");
                } else {
                    self.gen_expr(e)?;
                    self.convert_to(ty);
                    self.store_direct(ty, &format!("{}(%rbp)", off));
                }
            }
            Init::Str(bytes) => {
                let size = ty.size_of(&self.prog.ctx);
                for (i, b) in bytes.iter().enumerate() {
                    if i < size {
                        self.emit(&format!("movb ${}, {}(%rbp)", b, off + i as i64));
                    }
                }
            }
            Init::List(list) => match ty {
                Type::Array(elem, _) => {
                    let es = elem.size_of(&self.prog.ctx);
                    for (i, item) in list.iter().enumerate() {
                        self.init_at(elem, item, off + (i * es) as i64)?;
                    }
                }
                Type::Struct(id) | Type::Union(id) => {
                    let is_union = matches!(ty, Type::Union(_));
                    let members = self.prog.ctx.structs[*id].members.clone();
                    let limit = if is_union { 1 } else { members.len() };
                    for (i, item) in list.iter().enumerate() {
                        if i >= limit {
                            break;
                        }
                        self.init_at(&members[i].ty, item, off + members[i].offset as i64)?;
                    }
                }
                _ => {
                    if list.len() == 1 {
                        self.init_at(ty, &list[0], off)?;
                    }
                }
            },
        }
        Ok(())
    }

    fn emit_zero(&mut self, off: i64, size: usize) {
        if size == 0 {
            return;
        }
        self.emit(&format!("leaq {}(%rbp), %rdi", off));
        self.emit(&format!("movq ${}, %rcx", size));
        self.emit("xorl %eax, %eax");
        self.emit("rep stosb");
    }

    fn gen_addr(&mut self, e: &Expr) -> Result<()> {
        match &e.kind {
            ExprKind::Var(id) => {
                let o = &self.prog.objs[*id];
                if o.is_local {
                    self.emit(&format!("leaq {}(%rbp), %rax", o.offset));
                } else {
                    self.emit(&format!("leaq {}(%rip), %rax", o.name));
                }
                Ok(())
            }
            ExprKind::Deref(inner) => self.gen_expr(inner),
            ExprKind::Member(base, off) => {
                self.gen_addr(base)?;
                if *off != 0 {
                    self.emit(&format!("addq ${}, %rax", off));
                }
                Ok(())
            }
            ExprKind::Str(bytes) => {
                let label = self.string_label(bytes);
                self.emit(&format!("leaq {}(%rip), %rax", label));
                Ok(())
            }
            _ => Err(Error::plain("expression is not an lvalue")),
        }
    }

    fn gen_expr(&mut self, e: &Expr) -> Result<()> {
        match &e.kind {
            ExprKind::Num(v) => {
                self.emit_mov_imm(*v, "%rax");
            }
            ExprKind::Str(bytes) => {
                let label = self.string_label(bytes);
                self.emit(&format!("leaq {}(%rip), %rax", label));
            }
            ExprKind::Var(id) => {
                let o = &self.prog.objs[*id];
                if o.ty.is_array()
                    || o.ty.is_function()
                    || o.ty.is_struct_or_union()
                    || matches!(o.ty, Type::Void)
                {
                    if o.is_local {
                        self.emit(&format!("leaq {}(%rbp), %rax", o.offset));
                    } else {
                        self.emit(&format!("leaq {}(%rip), %rax", o.name));
                    }
                } else if o.is_local {
                    self.load_direct(&o.ty, &format!("{}(%rbp)", o.offset));
                } else {
                    self.load_direct(&o.ty, &format!("{}(%rip)", o.name));
                }
            }
            ExprKind::Addr(inner) => {
                self.gen_addr(inner)?;
            }
            ExprKind::Deref(inner) => {
                self.gen_expr(inner)?;
                if !(e.ty.is_array()
                    || e.ty.is_function()
                    || e.ty.is_struct_or_union()
                    || matches!(e.ty, Type::Void))
                {
                    self.load_indirect(&e.ty);
                }
            }
            ExprKind::Member(base, off) => {
                self.gen_addr(base)?;
                if *off != 0 {
                    self.emit(&format!("addq ${}, %rax", off));
                }
                if !(e.ty.is_array()
                    || e.ty.is_function()
                    || e.ty.is_struct_or_union()
                    || matches!(e.ty, Type::Void))
                {
                    self.load_indirect(&e.ty);
                }
            }
            ExprKind::Cast(inner) => {
                self.gen_expr(inner)?;
                self.convert_to(&e.ty);
            }
            ExprKind::Unary(op, inner) => {
                self.gen_unary(*op, inner, &e.ty)?;
            }
            ExprKind::Binary(op, lhs, rhs) => {
                self.gen_binary(*op, lhs, rhs, &e.ty)?;
            }
            ExprKind::Assign(lhs, rhs) => {
                self.gen_addr(lhs)?;
                self.emit("pushq %rax");
                self.depth += 1;
                if lhs.ty.is_struct_or_union() {
                    self.gen_addr(rhs)?;
                    self.emit("movq %rax, %rsi");
                    self.emit("popq %rdi");
                    self.depth -= 1;
                    self.emit("movq %rdi, %rax");
                    self.emit(&format!(
                        "movq ${}, %rcx",
                        lhs.ty.size_of(&self.prog.ctx)
                    ));
                    self.emit("rep movsb");
                } else {
                    self.gen_expr(rhs)?;
                    self.emit("popq %rdi");
                    self.depth -= 1;
                    self.convert_to(&lhs.ty);
                    self.store_indirect(&lhs.ty);
                    self.convert_to(&lhs.ty);
                }
            }
            ExprKind::CompoundAssign(op, lhs, rhs) => {
                self.gen_addr(lhs)?;
                self.emit("pushq %rax");
                self.depth += 1;
                self.load_indirect_from_stack(&lhs.ty);
                self.emit("pushq %rax");
                self.depth += 1;
                self.gen_expr(rhs)?;
                if matches!(op, BinOp::Add | BinOp::Sub) && lhs.ty.is_pointer() {
                    let step = lhs
                        .ty
                        .pointee()
                        .map(|t| t.size_of(&self.prog.ctx).max(1))
                        .unwrap_or(1);
                    if step != 1 {
                        self.emit(&format!("imulq ${}, %rax", step));
                    }
                }
                self.emit("popq %rdi");
                self.depth -= 1;
                self.emit("xchgq %rax, %rdi");
                self.gen_bin_values(*op, &lhs.ty, &rhs.ty, &lhs.ty)?;
                self.emit("popq %rdi");
                self.depth -= 1;
                self.convert_to(&lhs.ty);
                self.store_indirect(&lhs.ty);
                self.convert_to(&lhs.ty);
            }
            ExprKind::Cond(cond, then, els) => {
                let else_l = self.fresh();
                let end_l = self.fresh();
                self.gen_expr(cond)?;
                self.emit("cmpq $0, %rax");
                self.emit(&format!("je {}", else_l));
                self.gen_expr(then)?;
                self.convert_to(&e.ty);
                self.emit(&format!("jmp {}", end_l));
                self.emit(&format!("{}:", else_l));
                self.gen_expr(els)?;
                self.convert_to(&e.ty);
                self.emit(&format!("{}:", end_l));
            }
            ExprKind::Comma(a, b) => {
                self.gen_expr(a)?;
                self.gen_expr(b)?;
            }
            ExprKind::Call(callee, args) => {
                self.gen_call(callee, args, &e.ty)?;
            }
        }
        Ok(())
    }

    fn gen_unary(&mut self, op: UnOp, inner: &Expr, ty: &Type) -> Result<()> {
        match op {
            UnOp::Plus => {
                self.gen_expr(inner)?;
                self.convert_to(ty);
            }
            UnOp::Neg => {
                self.gen_expr(inner)?;
                self.emit("negq %rax");
                self.convert_to(ty);
            }
            UnOp::Not => {
                self.gen_expr(inner)?;
                self.emit("cmpq $0, %rax");
                self.emit("sete %al");
                self.emit("movzbl %al, %eax");
            }
            UnOp::BitNot => {
                self.gen_expr(inner)?;
                self.emit("notq %rax");
                self.convert_to(ty);
            }
            UnOp::PreInc | UnOp::PreDec | UnOp::PostInc | UnOp::PostDec => {
                let is_inc = matches!(op, UnOp::PreInc | UnOp::PostInc);
                let is_post = matches!(op, UnOp::PostInc | UnOp::PostDec);
                let step = if inner.ty.is_pointer() {
                    inner
                        .ty
                        .pointee()
                        .map(|t| t.size_of(&self.prog.ctx).max(1))
                        .unwrap_or(1)
                } else {
                    1
                };
                self.gen_addr(inner)?;
                self.emit("movq %rax, %r11");
                self.load_from_reg(&inner.ty, "%r11");
                self.emit("movq %rax, %rcx");
                if is_inc {
                    self.emit(&format!("addq ${}, %rax", step));
                } else {
                    self.emit(&format!("subq ${}, %rax", step));
                }
                self.convert_to(&inner.ty);
                self.store_to_reg(&inner.ty, "%r11");
                if is_post {
                    self.emit("movq %rcx, %rax");
                    self.convert_to(ty);
                } else {
                    self.convert_to(ty);
                }
            }
        }
        Ok(())
    }

    fn gen_binary(&mut self, op: BinOp, lhs: &Expr, rhs: &Expr, result_ty: &Type) -> Result<()> {
        if op == BinOp::LogAnd || op == BinOp::LogOr {
            let short = self.fresh();
            let end = self.fresh();
            self.gen_expr(lhs)?;
            self.emit("cmpq $0, %rax");
            if op == BinOp::LogAnd {
                self.emit(&format!("je {}", short));
            } else {
                self.emit(&format!("jne {}", short));
            }
            self.gen_expr(rhs)?;
            self.emit("cmpq $0, %rax");
            self.emit("setne %al");
            self.emit("movzbl %al, %eax");
            self.emit(&format!("jmp {}", end));
            self.emit(&format!("{}:", short));
            self.emit(if op == BinOp::LogAnd {
                "xorl %eax, %eax"
            } else {
                "movl $1, %eax"
            });
            self.emit(&format!("{}:", end));
            return Ok(());
        }

        if (op == BinOp::Add || op == BinOp::Sub) && lhs.ty.is_pointer() {
            if rhs.ty.is_integer() {
                let step = lhs
                    .ty
                    .pointee()
                    .map(|t| t.size_of(&self.prog.ctx).max(1))
                    .unwrap_or(1);
                self.gen_expr(lhs)?;
                self.emit("pushq %rax");
                self.depth += 1;
                self.gen_expr(rhs)?;
                if step != 1 {
                    self.emit(&format!("imulq ${}, %rax", step));
                }
                self.emit("movq %rax, %rdi");
                self.emit("popq %rax");
                self.depth -= 1;
                if op == BinOp::Add {
                    self.emit("addq %rdi, %rax");
                } else {
                    self.emit("subq %rdi, %rax");
                }
                return Ok(());
            }
            if op == BinOp::Sub && rhs.ty.is_pointer() {
                let step = lhs
                    .ty
                    .pointee()
                    .map(|t| t.size_of(&self.prog.ctx).max(1))
                    .unwrap_or(1);
                self.gen_expr(lhs)?;
                self.emit("pushq %rax");
                self.depth += 1;
                self.gen_expr(rhs)?;
                self.emit("movq %rax, %rdi");
                self.emit("popq %rax");
                self.depth -= 1;
                self.emit("subq %rdi, %rax");
                if step != 1 {
                    self.emit("cqto");
                    self.emit_mov_imm(step as i64, "%rdi");
                    self.emit("idivq %rdi");
                }
                return Ok(());
            }
        }
        if op == BinOp::Add && rhs.ty.is_pointer() && lhs.ty.is_integer() {
            let step = rhs
                .ty
                .pointee()
                .map(|t| t.size_of(&self.prog.ctx).max(1))
                .unwrap_or(1);
            self.gen_expr(rhs)?;
            self.emit("pushq %rax");
            self.depth += 1;
            self.gen_expr(lhs)?;
            if step != 1 {
                self.emit(&format!("imulq ${}, %rax", step));
            }
            self.emit("movq %rax, %rdi");
            self.emit("popq %rax");
            self.depth -= 1;
            self.emit("addq %rdi, %rax");
            return Ok(());
        }

        self.gen_expr(lhs)?;
        self.emit("pushq %rax");
        self.depth += 1;
        self.gen_expr(rhs)?;
        self.emit("movq %rax, %rdi");
        self.emit("popq %rax");
        self.depth -= 1;
        self.gen_bin_values(op, &lhs.ty, &rhs.ty, result_ty)
    }

    fn gen_bin_values(
        &mut self,
        op: BinOp,
        lhs_ty: &Type,
        rhs_ty: &Type,
        result_ty: &Type,
    ) -> Result<()> {
        let cmp = matches!(
            op,
            BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge | BinOp::Eq | BinOp::Ne
        );
        let ct = if cmp {
            if lhs_ty.is_pointer() || rhs_ty.is_pointer() {
                Type::ULong
            } else {
                usual_arith(lhs_ty, rhs_ty)
            }
        } else if matches!(op, BinOp::Shl | BinOp::Shr) {
            promote(lhs_ty)
        } else {
            usual_arith(lhs_ty, rhs_ty)
        };
        let wide = ct.size_of(&self.prog.ctx) == 8;
        let unsigned = ct.is_unsigned();
        match op {
            BinOp::Add => {
                if wide {
                    self.emit("addq %rdi, %rax");
                } else {
                    self.emit("addl %edi, %eax");
                    self.extend_result(result_ty);
                }
            }
            BinOp::Sub => {
                if wide {
                    self.emit("subq %rdi, %rax");
                } else {
                    self.emit("subl %edi, %eax");
                    self.extend_result(result_ty);
                }
            }
            BinOp::Mul => {
                if wide {
                    self.emit("imulq %rdi, %rax");
                } else {
                    self.emit("imull %edi, %eax");
                    self.extend_result(result_ty);
                }
            }
            BinOp::Div | BinOp::Mod => {
                if wide {
                    if unsigned {
                        self.emit("xorl %edx, %edx");
                        self.emit("divq %rdi");
                    } else {
                        self.emit("cqto");
                        self.emit("idivq %rdi");
                    }
                    if op == BinOp::Mod {
                        self.emit("movq %rdx, %rax");
                    }
                } else {
                    if unsigned {
                        self.emit("xorl %edx, %edx");
                        self.emit("divl %edi");
                    } else {
                        self.emit("cltd");
                        self.emit("idivl %edi");
                    }
                    if op == BinOp::Mod {
                        self.emit("movl %edx, %eax");
                    }
                    self.extend_result(result_ty);
                }
            }
            BinOp::Shl | BinOp::Shr => {
                self.emit("movq %rdi, %rcx");
                if wide {
                    if op == BinOp::Shl {
                        self.emit("shlq %cl, %rax");
                    } else if unsigned {
                        self.emit("shrq %cl, %rax");
                    } else {
                        self.emit("sarq %cl, %rax");
                    }
                } else {
                    if op == BinOp::Shl {
                        self.emit("shll %cl, %eax");
                    } else if unsigned {
                        self.emit("shrl %cl, %eax");
                    } else {
                        self.emit("sarl %cl, %eax");
                    }
                    self.extend_result(result_ty);
                }
            }
            BinOp::BitAnd => {
                if wide {
                    self.emit("andq %rdi, %rax");
                } else {
                    self.emit("andl %edi, %eax");
                    self.extend_result(result_ty);
                }
            }
            BinOp::BitXor => {
                if wide {
                    self.emit("xorq %rdi, %rax");
                } else {
                    self.emit("xorl %edi, %eax");
                    self.extend_result(result_ty);
                }
            }
            BinOp::BitOr => {
                if wide {
                    self.emit("orq %rdi, %rax");
                } else {
                    self.emit("orl %edi, %eax");
                    self.extend_result(result_ty);
                }
            }
            BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge | BinOp::Eq | BinOp::Ne => {
                if wide {
                    self.emit("cmpq %rdi, %rax");
                } else {
                    self.emit("cmpl %edi, %eax");
                }
                let set = match op {
                    BinOp::Eq => "sete",
                    BinOp::Ne => "setne",
                    BinOp::Lt => {
                        if unsigned {
                            "setb"
                        } else {
                            "setl"
                        }
                    }
                    BinOp::Le => {
                        if unsigned {
                            "setbe"
                        } else {
                            "setle"
                        }
                    }
                    BinOp::Gt => {
                        if unsigned {
                            "seta"
                        } else {
                            "setg"
                        }
                    }
                    BinOp::Ge => {
                        if unsigned {
                            "setae"
                        } else {
                            "setge"
                        }
                    }
                    _ => unreachable!(),
                };
                self.emit(&format!("{} %al", set));
                self.emit("movzbl %al, %eax");
            }
            BinOp::LogAnd | BinOp::LogOr => unreachable!(),
        }
        Ok(())
    }

    fn extend_result(&mut self, ty: &Type) {
        match ty {
            Type::Int | Type::Enum(_) => self.emit("movslq %eax, %rax"),
            Type::UInt => self.emit("movl %eax, %eax"),
            Type::Long | Type::ULong | Type::Ptr(_) => {}
            Type::Bool => {
                self.emit("cmpq $0, %rax");
                self.emit("setne %al");
                self.emit("movzbl %al, %eax");
            }
            Type::Char => self.emit("movsbq %al, %rax"),
            Type::UChar => self.emit("movzbq %al, %rax"),
            Type::Short => self.emit("movswq %ax, %rax"),
            Type::UShort => self.emit("movzwq %ax, %rax"),
            _ => {}
        }
    }

    fn gen_call(&mut self, callee: &Expr, args: &[Expr], ret_ty: &Type) -> Result<()> {
        let direct = match &callee.kind {
            ExprKind::Var(id) => {
                let o = &self.prog.objs[*id];
                o.is_function && !o.is_local
            }
            _ => false,
        };

        let mut callee_pushed = false;
        if !direct {
            self.gen_expr(callee)?;
            self.emit("pushq %rax");
            self.depth += 1;
            callee_pushed = true;
        }

        let n = args.len();
        let stack_args = n.saturating_sub(6);
        let pad = (self.depth + stack_args) % 2 != 0;
        if pad {
            self.emit("subq $8, %rsp");
            self.depth += 1;
        }

        let param_tys: Vec<Type> = callee
            .ty
            .func_parts()
            .map(|(_, p, _)| p.iter().map(|x| x.ty.clone()).collect())
            .unwrap_or_default();
        for (idx, a) in args.iter().enumerate().rev() {
            if a.ty.is_struct_or_union() {
                return Err(Error::plain(
                    "passing struct/union by value is not supported",
                ));
            }
            self.gen_expr(a)?;
            if idx < param_tys.len() {
                self.convert_to(&param_tys[idx]);
            }
            self.emit("pushq %rax");
            self.depth += 1;
        }

        let regs = ["%rdi", "%rsi", "%rdx", "%rcx", "%r8", "%r9"];
        for r in regs.iter().take(n.min(6)) {
            self.emit(&format!("popq {}", r));
            self.depth -= 1;
        }

        if callee_pushed {
            let off = stack_args * 8 + if pad { 8 } else { 0 };
            self.emit(&format!("movq {}(%rsp), %r11", off));
        }

        self.emit("movb $0, %al");
        if direct {
            let name = match &callee.kind {
                ExprKind::Var(id) => self.prog.objs[*id].name.clone(),
                _ => unreachable!(),
            };
            self.emit(&format!("call {}", name));
        } else {
            self.emit("call *%r11");
        }

        let cleanup = stack_args + if pad { 1 } else { 0 } + if callee_pushed { 1 } else { 0 };
        if cleanup > 0 {
            self.emit(&format!("addq ${}, %rsp", cleanup * 8));
            self.depth -= cleanup;
        }

        if !matches!(ret_ty, Type::Void) {
            self.convert_to(ret_ty);
        }
        Ok(())
    }

    fn load_direct(&mut self, ty: &Type, addr: &str) {
        match ty {
            Type::Char => self.emit(&format!("movsbq {}, %rax", addr)),
            Type::UChar | Type::Bool => self.emit(&format!("movzbq {}, %rax", addr)),
            Type::Short => self.emit(&format!("movswq {}, %rax", addr)),
            Type::UShort => self.emit(&format!("movzwq {}, %rax", addr)),
            Type::Int | Type::Enum(_) => self.emit(&format!("movslq {}, %rax", addr)),
            Type::UInt => self.emit(&format!("movl {}, %eax", addr)),
            Type::Long | Type::ULong | Type::Ptr(_) => self.emit(&format!("movq {}, %rax", addr)),
            _ => self.emit(&format!("leaq {}, %rax", addr)),
        }
    }

    fn load_indirect(&mut self, ty: &Type) {
        match ty {
            Type::Char => self.emit("movsbq (%rax), %rax"),
            Type::UChar | Type::Bool => self.emit("movzbq (%rax), %rax"),
            Type::Short => self.emit("movswq (%rax), %rax"),
            Type::UShort => self.emit("movzwq (%rax), %rax"),
            Type::Int | Type::Enum(_) => self.emit("movslq (%rax), %rax"),
            Type::UInt => self.emit("movl (%rax), %eax"),
            Type::Long | Type::ULong | Type::Ptr(_) => self.emit("movq (%rax), %rax"),
            _ => {}
        }
    }

    fn load_from_reg(&mut self, ty: &Type, reg: &str) {
        match ty {
            Type::Char => self.emit(&format!("movsbq ({}), %rax", reg)),
            Type::UChar | Type::Bool => self.emit(&format!("movzbq ({}), %rax", reg)),
            Type::Short => self.emit(&format!("movswq ({}), %rax", reg)),
            Type::UShort => self.emit(&format!("movzwq ({}), %rax", reg)),
            Type::Int | Type::Enum(_) => self.emit(&format!("movslq ({}), %rax", reg)),
            Type::UInt => self.emit(&format!("movl ({}), %eax", reg)),
            Type::Long | Type::ULong | Type::Ptr(_) => {
                self.emit(&format!("movq ({}), %rax", reg))
            }
            _ => {}
        }
    }

    fn load_indirect_from_stack(&mut self, ty: &Type) {
        self.emit("movq (%rsp), %rax");
        if !(ty.is_array()
            || ty.is_function()
            || ty.is_struct_or_union()
            || matches!(ty, Type::Void))
        {
            self.load_indirect(ty);
        }
    }

    fn store_direct(&mut self, ty: &Type, addr: &str) {
        match ty.size_of(&self.prog.ctx) {
            1 => self.emit(&format!("movb %al, {}", addr)),
            2 => self.emit(&format!("movw %ax, {}", addr)),
            4 => self.emit(&format!("movl %eax, {}", addr)),
            8 => self.emit(&format!("movq %rax, {}", addr)),
            _ => {}
        }
    }

    fn store_indirect(&mut self, ty: &Type) {
        match ty.size_of(&self.prog.ctx) {
            1 => self.emit("movb %al, (%rdi)"),
            2 => self.emit("movw %ax, (%rdi)"),
            4 => self.emit("movl %eax, (%rdi)"),
            8 => self.emit("movq %rax, (%rdi)"),
            _ => {}
        }
    }

    fn store_to_reg(&mut self, ty: &Type, reg: &str) {
        match ty.size_of(&self.prog.ctx) {
            1 => self.emit(&format!("movb %al, ({})", reg)),
            2 => self.emit(&format!("movw %ax, ({})", reg)),
            4 => self.emit(&format!("movl %eax, ({})", reg)),
            8 => self.emit(&format!("movq %rax, ({})", reg)),
            _ => {}
        }
    }

    fn convert_to(&mut self, to: &Type) {
        match to {
            Type::Bool => {
                self.emit("cmpq $0, %rax");
                self.emit("setne %al");
                self.emit("movzbl %al, %eax");
            }
            Type::Char => self.emit("movsbq %al, %rax"),
            Type::UChar => self.emit("movzbq %al, %rax"),
            Type::Short => self.emit("movswq %ax, %rax"),
            Type::UShort => self.emit("movzwq %ax, %rax"),
            Type::Int | Type::Enum(_) => self.emit("movslq %eax, %rax"),
            Type::UInt => self.emit("movl %eax, %eax"),
            Type::Long | Type::ULong | Type::Ptr(_) | Type::Void => {}
            _ => {}
        }
    }

    fn emit_mov_imm(&mut self, v: i64, reg: &str) {
        if v >= i32::MIN as i64 && v <= i32::MAX as i64 {
            self.emit(&format!("movq ${}, {}", v, reg));
        } else {
            self.emit(&format!("movabsq ${}, {}", v, reg));
        }
    }

    fn eval_cv(&mut self, e: &Expr) -> Result<CV> {
        match &e.kind {
            ExprKind::Num(v) => Ok(CV::Int(*v)),
            ExprKind::Cast(inner) => self.eval_cv(inner),
            ExprKind::Addr(inner) => self.eval_addr(inner),
            ExprKind::Str(bytes) => {
                let label = self.string_label(bytes);
                Ok(CV::Addr(label, 0))
            }
            ExprKind::Var(id) => {
                let o = &self.prog.objs[*id];
                if o.ty.is_array() || o.ty.is_function() {
                    Ok(CV::Addr(o.name.clone(), 0))
                } else {
                    Err(Error::plain("non-constant global initializer"))
                }
            }
            ExprKind::Unary(op, inner) => {
                let v = match self.eval_cv(inner)? {
                    CV::Int(v) => v,
                    _ => return Err(Error::plain("invalid address arithmetic")),
                };
                Ok(CV::Int(match op {
                    UnOp::Plus => v,
                    UnOp::Neg => v.wrapping_neg(),
                    UnOp::Not => (v == 0) as i64,
                    UnOp::BitNot => !v,
                    _ => return Err(Error::plain("non-constant initializer")),
                }))
            }
            ExprKind::Binary(op, a, b) => {
                let x = self.eval_cv(a)?;
                let y = self.eval_cv(b)?;
                match (op, x, y) {
                    (BinOp::Add, CV::Addr(s, o), CV::Int(v)) => {
                        let step = a.ty.pointee().map(|t| t.size_of(&self.prog.ctx).max(1)).unwrap_or(1);
                        Ok(CV::Addr(s, o + v * step as i64))
                    }
                    (BinOp::Add, CV::Int(v), CV::Addr(s, o)) => {
                        let step = b.ty.pointee().map(|t| t.size_of(&self.prog.ctx).max(1)).unwrap_or(1);
                        Ok(CV::Addr(s, o + v * step as i64))
                    }
                    (BinOp::Sub, CV::Addr(s, o), CV::Int(v)) => {
                        let step = a.ty.pointee().map(|t| t.size_of(&self.prog.ctx).max(1)).unwrap_or(1);
                        Ok(CV::Addr(s, o - v * step as i64))
                    }
                    (BinOp::Sub, CV::Addr(s1, o1), CV::Addr(s2, o2)) if s1 == s2 => {
                        let step = a.ty.pointee().map(|t| t.size_of(&self.prog.ctx).max(1)).unwrap_or(1);
                        Ok(CV::Int((o1 - o2) / step as i64))
                    }
                    (_, CV::Int(x), CV::Int(y)) => Ok(CV::Int(match op {
                        BinOp::Add => x.wrapping_add(y),
                        BinOp::Sub => x.wrapping_sub(y),
                        BinOp::Mul => x.wrapping_mul(y),
                        BinOp::Div => {
                            if y == 0 {
                                return Err(Error::plain("division by zero in initializer"));
                            }
                            x.wrapping_div(y)
                        }
                        BinOp::Mod => {
                            if y == 0 {
                                return Err(Error::plain("division by zero in initializer"));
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
                    })),
                    _ => Err(Error::plain("invalid address arithmetic in initializer")),
                }
            }
            ExprKind::Cond(c, a, b) => {
                let v = match self.eval_cv(c)? {
                    CV::Int(v) => v,
                    _ => return Err(Error::plain("non-constant condition")),
                };
                if v != 0 {
                    self.eval_cv(a)
                } else {
                    self.eval_cv(b)
                }
            }
            ExprKind::Comma(_, b) => self.eval_cv(b),
            ExprKind::Deref(inner) if e.ty.is_array() || e.ty.is_function() => {
                self.eval_cv(inner)
            }
            _ => Err(Error::plain("non-constant global initializer")),
        }
    }

    fn eval_addr(&mut self, e: &Expr) -> Result<CV> {
        match &e.kind {
            ExprKind::Var(id) => {
                let o = &self.prog.objs[*id];
                Ok(CV::Addr(o.name.clone(), 0))
            }
            ExprKind::Member(base, off) => match self.eval_addr(base)? {
                CV::Addr(s, o) => Ok(CV::Addr(s, o + *off as i64)),
                _ => Err(Error::plain("invalid address expression")),
            },
            ExprKind::Deref(inner) => self.eval_cv(inner),
            ExprKind::Str(bytes) => {
                let label = self.string_label(bytes);
                Ok(CV::Addr(label, 0))
            }
            _ => Err(Error::plain("invalid address expression")),
        }
    }
}

enum CV {
    Int(i64),
    Addr(String, i64),
}

fn sanitize(name: &str) -> String {
    name.chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '_' })
        .collect()
}

fn arg_reg(i: usize, size: usize) -> &'static str {
    const R8: [&str; 6] = ["%dil", "%sil", "%dl", "%cl", "%r8b", "%r9b"];
    const R16: [&str; 6] = ["%di", "%si", "%dx", "%cx", "%r8w", "%r9w"];
    const R32: [&str; 6] = ["%edi", "%esi", "%edx", "%ecx", "%r8d", "%r9d"];
    const R64: [&str; 6] = ["%rdi", "%rsi", "%rdx", "%rcx", "%r8", "%r9"];
    match size {
        1 => R8[i],
        2 => R16[i],
        4 => R32[i],
        _ => R64[i],
    }
}

fn store_ins(ty: &Type) -> &'static str {
    match ty.size_of_placeholder() {
        1 => "movb",
        2 => "movw",
        4 => "movl",
        _ => "movq",
    }
}

fn rax_name(ty: &Type) -> &'static str {
    match ty.size_of_placeholder() {
        1 => "al",
        2 => "ax",
        4 => "eax",
        _ => "rax",
    }
}

trait SizePlaceholder {
    fn size_of_placeholder(&self) -> usize;
}

impl SizePlaceholder for Type {
    fn size_of_placeholder(&self) -> usize {
        match self {
            Type::Bool | Type::Char | Type::UChar => 1,
            Type::Short | Type::UShort => 2,
            Type::Int | Type::UInt | Type::Enum(_) => 4,
            Type::Long | Type::ULong | Type::Ptr(_) => 8,
            _ => 8,
        }
    }
}
