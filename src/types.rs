use std::fmt;

#[derive(Clone, Debug, PartialEq)]
pub struct Param {
    pub name: Option<String>,
    pub ty: Type,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Type {
    Void,
    Bool,
    Char,
    UChar,
    Short,
    UShort,
    Int,
    UInt,
    Long,
    ULong,
    Ptr(Box<Type>),
    Array(Box<Type>, usize),
    Func {
        ret: Box<Type>,
        params: Vec<Param>,
        variadic: bool,
    },
    Struct(usize),
    Union(usize),
    Enum(usize),
}

impl Type {
    pub fn is_integer(&self) -> bool {
        matches!(
            self,
            Type::Bool
                | Type::Char
                | Type::UChar
                | Type::Short
                | Type::UShort
                | Type::Int
                | Type::UInt
                | Type::Long
                | Type::ULong
                | Type::Enum(_)
        )
    }

    pub fn is_pointer(&self) -> bool {
        matches!(self, Type::Ptr(_))
    }

    pub fn is_array(&self) -> bool {
        matches!(self, Type::Array(_, _))
    }

    pub fn is_function(&self) -> bool {
        matches!(self, Type::Func { .. })
    }

    pub fn is_struct_or_union(&self) -> bool {
        matches!(self, Type::Struct(_) | Type::Union(_))
    }

    pub fn is_unsigned(&self) -> bool {
        matches!(self, Type::Bool | Type::UChar | Type::UShort | Type::UInt | Type::ULong)
            || self.is_pointer()
    }

    pub fn decay(&self) -> Type {
        match self {
            Type::Array(elem, _) => Type::Ptr(elem.clone()),
            Type::Func { .. } => Type::Ptr(Box::new(self.clone())),
            _ => self.clone(),
        }
    }

    pub fn pointee(&self) -> Option<&Type> {
        match self {
            Type::Ptr(t) => Some(t),
            Type::Array(t, _) => Some(t),
            _ => None,
        }
    }

    pub fn func_parts(&self) -> Option<(&Type, &[Param], bool)> {
        match self {
            Type::Func { ret, params, variadic } => Some((ret, params, *variadic)),
            Type::Ptr(inner) => match inner.as_ref() {
                Type::Func { ret, params, variadic } => Some((ret, params, *variadic)),
                _ => None,
            },
            _ => None,
        }
    }

    pub fn size_of(&self, ctx: &TypeCtx) -> usize {
        match self {
            Type::Void => 1,
            Type::Bool | Type::Char | Type::UChar => 1,
            Type::Short | Type::UShort => 2,
            Type::Int | Type::UInt | Type::Enum(_) => 4,
            Type::Long | Type::ULong | Type::Ptr(_) => 8,
            Type::Array(elem, n) => elem.size_of(ctx) * *n,
            Type::Func { .. } => 1,
            Type::Struct(id) => ctx.structs[*id].size,
            Type::Union(id) => ctx.structs[*id].size,
        }
    }

    pub fn align_of(&self, ctx: &TypeCtx) -> usize {
        match self {
            Type::Void => 1,
            Type::Bool | Type::Char | Type::UChar => 1,
            Type::Short | Type::UShort => 2,
            Type::Int | Type::UInt | Type::Enum(_) => 4,
            Type::Long | Type::ULong | Type::Ptr(_) => 8,
            Type::Array(elem, _) => elem.align_of(ctx),
            Type::Func { .. } => 1,
            Type::Struct(id) => ctx.structs[*id].align.max(1),
            Type::Union(id) => ctx.structs[*id].align.max(1),
        }
    }
}

impl fmt::Display for Type {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Type::Void => write!(f, "void"),
            Type::Bool => write!(f, "_Bool"),
            Type::Char => write!(f, "char"),
            Type::UChar => write!(f, "unsigned char"),
            Type::Short => write!(f, "short"),
            Type::UShort => write!(f, "unsigned short"),
            Type::Int => write!(f, "int"),
            Type::UInt => write!(f, "unsigned int"),
            Type::Long => write!(f, "long"),
            Type::ULong => write!(f, "unsigned long"),
            Type::Ptr(t) => write!(f, "{}*", t),
            Type::Array(t, n) => write!(f, "{}[{}]", t, n),
            Type::Func { ret, .. } => write!(f, "{}()", ret),
            Type::Struct(id) => write!(f, "struct#{}", id),
            Type::Union(id) => write!(f, "union#{}", id),
            Type::Enum(id) => write!(f, "enum#{}", id),
        }
    }
}

#[derive(Clone, Debug)]
pub struct Member {
    pub name: String,
    pub ty: Type,
    pub offset: usize,
}

#[derive(Clone, Debug)]
pub struct StructDef {
    #[allow(dead_code)]
    pub name: Option<String>,
    pub members: Vec<Member>,
    pub size: usize,
    pub align: usize,
    pub is_union: bool,
    pub complete: bool,
}

#[derive(Clone, Debug)]
pub struct EnumDef {
    #[allow(dead_code)]
    pub name: Option<String>,
    pub complete: bool,
}

#[derive(Default)]
pub struct TypeCtx {
    pub structs: Vec<StructDef>,
    pub enums: Vec<EnumDef>,
}

impl TypeCtx {
    pub fn new() -> Self {
        TypeCtx::default()
    }

    pub fn add_incomplete(&mut self, name: Option<String>, is_union: bool) -> usize {
        self.structs.push(StructDef {
            name,
            members: Vec::new(),
            size: 0,
            align: 1,
            is_union,
            complete: false,
        });
        self.structs.len() - 1
    }

    pub fn add_enum(&mut self, name: Option<String>, complete: bool) -> usize {
        self.enums.push(EnumDef { name, complete });
        self.enums.len() - 1
    }

    pub fn define_struct(&mut self, id: usize, members: Vec<Member>) {
        let is_union = self.structs[id].is_union;
        let mut size = 0usize;
        let mut align = 1usize;
        let mut out = Vec::new();
        for m in members {
            let ma = m.ty.align_of(self).max(1);
            align = align.max(ma);
            let off = if is_union {
                0
            } else {
                align_up(size, ma)
            };
            let ms = m.ty.size_of(self);
            if is_union {
                size = size.max(ms);
            } else {
                size = off + ms;
            }
            out.push(Member {
                name: m.name,
                ty: m.ty,
                offset: off,
            });
        }
        let def = &mut self.structs[id];
        def.members = out;
        def.size = align_up(size, align);
        def.align = align;
        def.complete = true;
    }

    pub fn find_member(&self, id: usize, name: &str) -> Option<&Member> {
        self.structs[id].members.iter().find(|m| m.name == name)
    }

    pub fn struct_id(&self, ty: &Type) -> Option<usize> {
        match ty {
            Type::Struct(id) | Type::Union(id) => Some(*id),
            _ => None,
        }
    }
}

pub fn align_up(n: usize, align: usize) -> usize {
    if align <= 1 {
        n
    } else {
        (n + align - 1) / align * align
    }
}

pub fn promote(t: &Type) -> Type {
    match t {
        Type::Bool | Type::Char | Type::UChar | Type::Short | Type::UShort | Type::Enum(_) => {
            Type::Int
        }
        _ => t.clone(),
    }
}

fn rank(t: &Type) -> u32 {
    match t {
        Type::Bool => 0,
        Type::Char | Type::UChar => 1,
        Type::Short | Type::UShort => 2,
        Type::Int | Type::UInt | Type::Enum(_) => 3,
        Type::Long | Type::ULong | Type::Ptr(_) => 4,
        _ => 3,
    }
}

pub fn usual_arith(a: &Type, b: &Type) -> Type {
    if a.is_pointer() || b.is_pointer() {
        return Type::ULong;
    }
    let a = promote(a);
    let b = promote(b);
    if a == b {
        return a;
    }
    if a.is_unsigned() == b.is_unsigned() {
        return if rank(&a) >= rank(&b) { a } else { b };
    }
    let (u, s) = if a.is_unsigned() { (&a, &b) } else { (&b, &a) };
    if rank(u) >= rank(s) {
        return u.clone();
    }
    match (&s, &u) {
        (Type::Long, Type::UInt) => Type::Long,
        _ => u.clone(),
    }
}
