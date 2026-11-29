//! **The X11 wire protocol, generated from the pinned xcb-proto XMLs at
//! build time.** The files in `protocols/` are links to the copies the
//! manifest pins by hash in `docs/research/sources/`, which the published
//! crate carries as files; nothing here is transcribed by hand.
//!
//! The reader follows the shape `xcb.xsd` gives the files: `xcb` holds
//! `xidtype`, `xidunion`, `typedef`, `enum`, `struct`, `union`, `request`
//! (with its `reply`), `event`, `eventcopy`, `error` and `errorcopy`, and a
//! body holds `field`, `pad`, `list`, `exprfield`, `switch` and `fd`. A tag
//! the schema does not name, or a file that does not parse, fails the build
//! rather than producing a module with a hole in it. A construct the schema
//! names and this generator does not yet emit skips its item by name, and
//! the crate's `SKIPPED` lists every such item.

use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::fmt::Write as _;
use std::fs;
use std::path::Path;

/// The module each pinned file becomes, and the file, in import order.
const FILES: &[(&str, &str)] = &[
    ("xproto", "xproto.xml"),
    ("bigreq", "bigreq.xml"),
    ("xc_misc", "xc_misc.xml"),
    ("ge", "ge.xml"),
];

// ---------------------------------------------------------------- the XML

#[derive(Debug, Default)]
struct El {
    name: String,
    attrs: Vec<(String, String)>,
    kids: Vec<El>,
    text: String,
}

impl El {
    fn attr(&self, k: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(a, _)| a == k)
            .map(|(_, v)| v.as_str())
    }
    fn need(&self, k: &str) -> &str {
        self.attr(k)
            .unwrap_or_else(|| panic!("<{}> has no `{k}`", self.name))
    }
    fn elems(&self) -> impl Iterator<Item = &El> {
        self.kids.iter().filter(|k| k.name != "doc")
    }
}

fn unescape(s: &str) -> String {
    s.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

fn parse_tag(s: &str, file: &str) -> (El, bool, bool) {
    let closing = s.starts_with('/');
    let selfclose = s.ends_with('/');
    let body = s.trim_start_matches('/').trim_end_matches('/').trim();
    let (name, rest) = match body.find(char::is_whitespace) {
        Some(i) => (&body[..i], &body[i..]),
        None => (body, ""),
    };
    let mut el = El {
        name: name.to_string(),
        ..El::default()
    };
    let mut rest = rest.trim();
    while !rest.is_empty() {
        let eq = rest
            .find('=')
            .unwrap_or_else(|| panic!("{file}: attribute without a value in <{name}>"));
        let key = rest[..eq].trim().to_string();
        let after = rest[eq + 1..].trim_start();
        let q = after.chars().next().unwrap_or(' ');
        assert!(
            q == '"' || q == '\'',
            "{file}: unquoted attribute in <{name}>"
        );
        let end = after[1..]
            .find(q)
            .unwrap_or_else(|| panic!("{file}: unterminated attribute in <{name}>"))
            + 1;
        el.attrs.push((key, unescape(&after[1..end])));
        rest = after[end + 1..].trim_start();
    }
    (el, closing, selfclose)
}

fn parse_xml(xml: &str, file: &str) -> El {
    let mut stack = vec![El::default()];
    let mut i = 0;
    while i < xml.len() {
        let rest = &xml[i..];
        let skip = |open: &str, close: &str| -> usize {
            rest.find(close)
                .unwrap_or_else(|| panic!("{file}: unterminated {open}"))
                + close.len()
        };
        if rest.starts_with("<!--") {
            i += skip("<!--", "-->");
        } else if let Some(cdata) = rest.strip_prefix("<![CDATA[") {
            let end = cdata
                .find("]]>")
                .unwrap_or_else(|| panic!("{file}: unterminated CDATA"));
            if let Some(top) = stack.last_mut() {
                top.text.push_str(&cdata[..end]);
            }
            i += 9 + end + 3;
        } else if rest.starts_with("<?") {
            i += skip("<?", "?>");
        } else if rest.starts_with("<!") {
            i += skip("<!", ">");
        } else if rest.starts_with('<') {
            let end = rest
                .find('>')
                .unwrap_or_else(|| panic!("{file}: unterminated tag"));
            let (el, closing, selfclose) = parse_tag(&rest[1..end], file);
            if closing {
                let done = stack.pop().unwrap_or_default();
                assert!(
                    done.name == el.name,
                    "{file}: </{}> closes <{}>",
                    el.name,
                    done.name
                );
                stack
                    .last_mut()
                    .unwrap_or_else(|| panic!("{file}: </{}> closes nothing", el.name))
                    .kids
                    .push(done);
            } else if selfclose {
                stack
                    .last_mut()
                    .unwrap_or_else(|| panic!("{file}: a tag outside the document"))
                    .kids
                    .push(el);
            } else {
                stack.push(el);
            }
            i += end + 1;
        } else {
            let end = rest.find('<').unwrap_or(rest.len());
            if let Some(top) = stack.last_mut() {
                top.text.push_str(&unescape(&rest[..end]));
            }
            i += end;
        }
    }
    assert!(
        stack.len() == 1,
        "{file}: unclosed <{}>",
        stack.last().map_or("", |e| &e.name)
    );
    let doc = stack.pop().unwrap_or_default();
    let mut roots = doc.kids.into_iter().filter(|k| k.name == "xcb");
    let root = roots.next().unwrap_or_else(|| panic!("{file}: no <xcb>"));
    assert!(roots.next().is_none(), "{file}: two <xcb>");
    root
}

// ---------------------------------------------------------------- names

const KEYWORDS: &[&str] = &[
    "as", "break", "const", "continue", "crate", "else", "enum", "extern", "false", "fn", "for",
    "if", "impl", "in", "let", "loop", "match", "mod", "move", "mut", "pub", "ref", "return",
    "static", "struct", "super", "trait", "true", "type", "unsafe", "use", "where", "while",
    "async", "await", "dyn", "abstract", "become", "box", "do", "final", "macro", "override",
    "priv", "typeof", "unsized", "virtual", "yield", "try", "gen",
];

/// `VISUALTYPE` -> `Visualtype`, `CUT_BUFFER0` -> `CutBuffer0`,
/// `KeyPress` stays; a leading digit takes an `N`.
fn camel(s: &str) -> String {
    let upper = !s.chars().any(|c| c.is_ascii_lowercase());
    let mut out = String::new();
    for part in s.split(|c: char| !c.is_ascii_alphanumeric()) {
        let mut cs = part.chars();
        if let Some(f) = cs.next() {
            out.push(f.to_ascii_uppercase());
            let tail: String = cs.collect();
            out.push_str(&if upper {
                tail.to_ascii_lowercase()
            } else {
                tail
            });
        }
    }
    if out.starts_with(|c: char| c.is_ascii_digit()) {
        out.insert(0, 'N');
    }
    out
}

/// `nKeys` -> `n_keys`; a keyword takes `r#`.
fn snake(s: &str) -> String {
    let mut out = String::new();
    let mut prev_lower = false;
    for c in s.chars() {
        if c.is_ascii_uppercase() {
            if prev_lower {
                out.push('_');
            }
            out.push(c.to_ascii_lowercase());
            prev_lower = false;
        } else if c.is_ascii_alphanumeric() {
            out.push(c);
            prev_lower = c.is_ascii_lowercase() || c.is_ascii_digit();
        } else {
            out.push('_');
            prev_lower = false;
        }
    }
    if out.starts_with(|c: char| c.is_ascii_digit()) {
        out.insert(0, 'n');
    }
    if KEYWORDS.contains(&out.as_str()) {
        format!("r#{out}")
    } else {
        out
    }
}

/// A field's name as a local or a struct key, without `r#`.
fn bare(s: &str) -> String {
    match s.strip_prefix("r#") {
        Some(k) => k.to_string(),
        None => snake(s).trim_start_matches("r#").to_string(),
    }
}

/// `CamelCase` -> `SCREAMING_CASE`, for a mask's constants.
fn screaming(s: &str) -> String {
    let c = camel(s);
    let mut out = String::new();
    let cs: Vec<char> = c.chars().collect();
    for (i, ch) in cs.iter().enumerate() {
        if i > 0 && ch.is_ascii_uppercase() {
            let prev = cs[i - 1];
            let next_lower = cs.get(i + 1).is_some_and(|n| n.is_ascii_lowercase());
            if prev.is_ascii_lowercase() || prev.is_ascii_digit() || next_lower {
                out.push('_');
            }
        }
        out.push(ch.to_ascii_uppercase());
    }
    out
}

// ---------------------------------------------------------------- types

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Prim {
    U8,
    U16,
    U32,
    U64,
    I8,
    I16,
    I32,
    I64,
    F32,
    F64,
}

impl Prim {
    fn of(xml: &str) -> Option<Prim> {
        Some(match xml {
            "CARD8" | "BYTE" | "BOOL" | "char" | "void" => Prim::U8,
            "CARD16" => Prim::U16,
            "CARD32" => Prim::U32,
            "CARD64" => Prim::U64,
            "INT8" => Prim::I8,
            "INT16" => Prim::I16,
            "INT32" => Prim::I32,
            "INT64" => Prim::I64,
            "float" => Prim::F32,
            "double" => Prim::F64,
            _ => return None,
        })
    }
    fn size(self) -> usize {
        match self {
            Prim::U8 | Prim::I8 => 1,
            Prim::U16 | Prim::I16 => 2,
            Prim::U32 | Prim::I32 | Prim::F32 => 4,
            Prim::U64 | Prim::I64 | Prim::F64 => 8,
        }
    }
    fn rust(self) -> &'static str {
        match self {
            Prim::U8 => "u8",
            Prim::U16 => "u16",
            Prim::U32 => "u32",
            Prim::U64 => "u64",
            Prim::I8 => "i8",
            Prim::I16 => "i16",
            Prim::I32 => "i32",
            Prim::I64 => "i64",
            Prim::F32 => "f32",
            Prim::F64 => "f64",
        }
    }
    /// The unsigned word of the same width.
    fn word(self) -> &'static str {
        match self.size() {
            1 => "u8",
            2 => "u16",
            4 => "u32",
            _ => "u64",
        }
    }
    fn float(self) -> bool {
        matches!(self, Prim::F32 | Prim::F64)
    }
}

/// What a type name resolves to.
#[derive(Clone, Debug)]
enum Kind {
    Prim(Prim),
    Xid,
    XidUnion,
    /// A struct of this many bytes, or a variable one.
    Struct(Option<usize>),
    Union(usize),
}

#[derive(Clone, Debug)]
struct Ty {
    /// The Rust path, from inside any generated module.
    path: String,
    kind: Kind,
}

impl Ty {
    fn size(&self) -> Option<usize> {
        match self.kind {
            Kind::Prim(p) => Some(p.size()),
            Kind::Xid | Kind::XidUnion => Some(4),
            Kind::Struct(s) => s,
            Kind::Union(n) => Some(n),
        }
    }
    fn prim(&self) -> Option<Prim> {
        match self.kind {
            Kind::Prim(p) => Some(p),
            Kind::Xid | Kind::XidUnion => Some(Prim::U32),
            _ => None,
        }
    }
    fn is_byte(&self) -> bool {
        matches!(self.kind, Kind::Prim(Prim::U8))
    }
}

#[derive(Clone, Debug)]
struct EnumDef {
    path: String,
    mask: bool,
    items: Vec<(String, u64)>,
}

/// A field's type: its wire type and what Rust sees.
#[derive(Clone, Debug)]
struct Ft {
    wire: Ty,
    view: View,
}

#[derive(Clone, Debug)]
enum View {
    Base,
    Enum(String),
    Mask(String),
}

impl Ft {
    fn rust(&self) -> String {
        match &self.view {
            View::Base => self.wire.path.clone(),
            View::Enum(p) | View::Mask(p) => p.clone(),
        }
    }
    fn float(&self) -> bool {
        self.wire.prim().is_some_and(Prim::float)
    }
    /// The unsigned word of `val`, a value of this field's Rust type.
    fn word(&self, val: &str) -> String {
        let p = self.wire.prim().unwrap_or(Prim::U32);
        let w = p.word();
        match &self.view {
            View::Enum(_) if w == "u32" => format!("{val}.to_wire()"),
            View::Enum(_) => format!("({val}.to_wire() as {w})"),
            View::Mask(_) if w == "u32" => format!("{val}.0"),
            View::Mask(_) => format!("({val}.0 as {w})"),
            View::Base => match self.wire.kind {
                Kind::Xid => format!("{val}.0"),
                Kind::XidUnion => format!("{val}.0"),
                _ => match p {
                    Prim::F32 | Prim::F64 => format!("{val}.to_bits()"),
                    Prim::I8 | Prim::I16 | Prim::I32 | Prim::I64 => format!("({val} as {w})"),
                    _ => val.to_string(),
                },
            },
        }
    }
    /// This field's Rust value from `raw`, its unsigned word.
    fn of_word(&self, raw: &str) -> String {
        let p = self.wire.prim().unwrap_or(Prim::U32);
        match &self.view {
            View::Enum(e) if p.size() == 4 => format!("{e}::from_wire({raw})"),
            View::Enum(e) => format!("{e}::from_wire(u32::from({raw}))"),
            View::Mask(m) if p.size() == 4 => format!("{m}({raw})"),
            View::Mask(m) if p == Prim::U64 => format!("{m}({raw} as u32)"),
            View::Mask(m) => format!("{m}(u32::from({raw}))"),
            View::Base => match self.wire.kind {
                Kind::Xid => format!("{}({raw})", self.wire.path),
                Kind::XidUnion => format!("{}({raw})", self.wire.path),
                _ => match p {
                    Prim::F32 => format!("f32::from_bits({raw})"),
                    Prim::F64 => format!("f64::from_bits({raw})"),
                    Prim::I8 | Prim::I16 | Prim::I32 | Prim::I64 => {
                        format!("({raw} as {})", p.rust())
                    }
                    _ => raw.to_string(),
                },
            },
        }
    }
}

fn rd(p: Prim, b: &str, off: &str) -> String {
    format!("r{}({b}, {off})", p.size() * 8)
}

/// Loads a fixed-size value of `ft` at `off` in `b`.
fn load(ft: &Ft, b: &str, off: &str) -> String {
    match ft.wire.kind {
        Kind::Struct(_) | Kind::Union(_) => format!("{}::load(sub({b}, {off}))", ft.wire.path),
        _ => {
            let p = ft.wire.prim().unwrap_or(Prim::U32);
            ft.of_word(&rd(p, b, off))
        }
    }
}

/// Stores `val` of `ft` at `off` in `b`.
fn store(ft: &Ft, b: &str, off: &str, val: &str) -> String {
    match ft.wire.kind {
        Kind::Struct(_) | Kind::Union(_) => format!("{val}.store(sub_mut({b}, {off}));"),
        _ => {
            let p = ft.wire.prim().unwrap_or(Prim::U32);
            format!("w{}({b}, {off}, {});", p.size() * 8, ft.word(val))
        }
    }
}

// ---------------------------------------------------------------- bodies

#[derive(Clone, Debug)]
enum Expr {
    Field(String),
    Value(u64),
    Op(String, Box<Expr>, Box<Expr>),
    Unop(String, Box<Expr>),
    Popcount(Box<Expr>),
}

#[derive(Clone, Debug)]
enum Node {
    Field(String, Ft),
    Pad(usize),
    Align(usize),
    List(String, Ft, Option<Expr>),
    ExprField(String, Ft, Expr),
    /// A request's value list: the mask field it reads and, per bit, one
    /// field.
    Switch(String, String, Vec<(u64, String, Ft)>),
    Fd,
}

impl Node {
    /// Bytes of a node whose size does not depend on the data.
    fn fixed(&self) -> Option<usize> {
        match self {
            Node::Field(_, ft) | Node::ExprField(_, ft, _) => ft.wire.size(),
            Node::Pad(n) => Some(*n),
            Node::List(_, ft, Some(Expr::Value(n))) => ft.wire.size().map(|s| s * *n as usize),
            Node::Fd => Some(0),
            _ => None,
        }
    }
}

struct Proto {
    module: String,
    imports: Vec<String>,
    types: BTreeMap<String, Ty>,
    enums: BTreeMap<String, EnumDef>,
    names: BTreeSet<String>,
    out: String,
    skipped: Vec<String>,
    decoders: Vec<String>,
}

type Unsupported = String;

/// The modules generated so far: their types and enums, by XML name.
type Done = BTreeMap<String, (BTreeMap<String, Ty>, BTreeMap<String, EnumDef>)>;

struct Gen<'a> {
    done: &'a Done,
    p: Proto,
}

impl Gen<'_> {
    fn ty(&self, name: &str) -> Result<Ty, Unsupported> {
        if name == "fd" {
            return Err("fd".into());
        }
        if let Some(p) = Prim::of(name) {
            return Ok(Ty {
                path: p.rust().into(),
                kind: Kind::Prim(p),
            });
        }
        let (m, n) = match name.split_once(':') {
            Some((m, n)) => (Some(m), n),
            None => (None, name),
        };
        if m.is_none_or(|m| m == self.p.module) {
            if let Some(t) = self.p.types.get(n) {
                return Ok(t.clone());
            }
        }
        for imp in &self.p.imports {
            if m.is_some_and(|m| m != imp) {
                continue;
            }
            if let Some(t) = self.done.get(imp).and_then(|(t, _)| t.get(n)) {
                return Ok(t.clone());
            }
        }
        panic!("{}: unknown type `{name}`", self.p.module)
    }

    fn enum_def(&self, name: &str) -> EnumDef {
        let (m, n) = match name.split_once(':') {
            Some((m, n)) => (Some(m), n),
            None => (None, name),
        };
        if m.is_none_or(|m| m == self.p.module) {
            if let Some(e) = self.p.enums.get(n) {
                return e.clone();
            }
        }
        for imp in &self.p.imports {
            if let Some(e) = self.done.get(imp).and_then(|(_, e)| e.get(n)) {
                return e.clone();
            }
        }
        panic!("{}: unknown enum `{name}`", self.p.module)
    }

    fn ft(&self, el: &El) -> Result<Ft, Unsupported> {
        let wire = self.ty(el.need("type"))?;
        let view = if let Some(e) = el.attr("enum") {
            let d = self.enum_def(e);
            if d.mask {
                View::Mask(d.path)
            } else {
                View::Enum(d.path)
            }
        } else if let Some(m) = el.attr("mask") {
            View::Mask(self.enum_def(m).path)
        } else if el.need("type") == "BOOL" {
            View::Enum("Boolean".into())
        } else {
            View::Base
        };
        if !matches!(view, View::Base) && wire.prim().is_none() {
            return Ok(Ft {
                wire,
                view: View::Base,
            });
        }
        Ok(Ft { wire, view })
    }

    fn expr(&self, el: &El) -> Result<Expr, Unsupported> {
        let kids: Vec<&El> = el.elems().collect();
        Ok(match el.name.as_str() {
            "fieldref" => Expr::Field(el.text.trim().to_string()),
            "value" => Expr::Value(num(el.text.trim())),
            "bit" => Expr::Value(1u64 << num(el.text.trim())),
            "enumref" => {
                let d = self.enum_def(el.need("ref"));
                let item = el.text.trim();
                let v = d
                    .items
                    .iter()
                    .find(|(n, _)| n == item)
                    .unwrap_or_else(|| panic!("no `{item}` in enum `{}`", d.path))
                    .1;
                Expr::Value(v)
            }
            "op" => {
                assert!(kids.len() == 2, "<op> takes two operands");
                Expr::Op(
                    el.need("op").into(),
                    Box::new(self.expr(kids[0])?),
                    Box::new(self.expr(kids[1])?),
                )
            }
            "unop" => Expr::Unop(el.need("op").into(), Box::new(self.expr(kids[0])?)),
            "popcount" => Expr::Popcount(Box::new(self.expr(kids[0])?)),
            "sumof" | "paramref" | "listelement-ref" => return Err(el.name.clone()),
            other => panic!("{}: `{other}` is not an expression", self.p.module),
        })
    }

    fn body(&self, el: &El, request: bool) -> Result<Vec<Node>, Unsupported> {
        let mut out = Vec::new();
        for k in el.elems() {
            match k.name.as_str() {
                "field" => out.push(Node::Field(snake(k.need("name")), self.ft(k)?)),
                "pad" => match (k.attr("bytes"), k.attr("align")) {
                    (Some(b), _) => out.push(Node::Pad(num(b) as usize)),
                    (_, Some(a)) => out.push(Node::Align(num(a) as usize)),
                    _ => panic!("<pad> with neither `bytes` nor `align`"),
                },
                "list" => {
                    let ft = self.ft(k)?;
                    let len = match k.elems().next() {
                        Some(e) => Some(self.expr(e)?),
                        None => None,
                    };
                    out.push(Node::List(snake(k.need("name")), ft, len));
                }
                "exprfield" => {
                    let e = k
                        .elems()
                        .next()
                        .unwrap_or_else(|| panic!("empty <exprfield>"));
                    out.push(Node::ExprField(
                        snake(k.need("name")),
                        self.ft(k)?,
                        self.expr(e)?,
                    ));
                }
                "fd" => out.push(Node::Fd),
                "switch" => {
                    if !request {
                        return Err("switch outside a request".into());
                    }
                    out.push(self.value_list(k)?);
                }
                "reply" | "required_start_align" => {}
                "length" | "eventstruct" => return Err(k.name.clone()),
                other => panic!("{}: `<{other}>` is not a body element", self.p.module),
            }
        }
        Ok(out)
    }

    fn value_list(&self, sw: &El) -> Result<Node, Unsupported> {
        let mut kids = sw.elems();
        let mask = match self.expr(kids.next().unwrap_or_else(|| panic!("empty <switch>")))? {
            Expr::Field(f) => snake(&f),
            _ => return Err("switch over an expression".into()),
        };
        let mut cases = Vec::new();
        for c in kids {
            if c.name != "bitcase" {
                return Err(format!("<{}> in a switch", c.name));
            }
            let mut bit = 0u64;
            let mut field = None;
            for e in c.elems() {
                match e.name.as_str() {
                    "enumref" | "value" | "bit" | "op" => match self.expr(e)? {
                        Expr::Value(v) => bit |= v,
                        _ => return Err("bitcase over a field".into()),
                    },
                    "field" if field.is_none() => {
                        field = Some((snake(e.need("name")), self.ft(e)?));
                    }
                    _ => return Err("bitcase with more than one field".into()),
                }
            }
            let (n, ft) = field.ok_or("bitcase with no field")?;
            if ft.wire.size().is_none() {
                return Err("bitcase of a variable type".into());
            }
            cases.push((bit, n, ft));
        }
        cases.sort_by_key(|c| c.0);
        Ok(Node::Switch(snake(sw.need("name")), mask, cases))
    }

    fn claim(&mut self, name: &str) {
        assert!(
            self.p.names.insert(name.to_string()),
            "{}: two items named `{name}`",
            self.p.module
        );
    }

    fn emit(&mut self, s: &str) {
        self.p.out.push_str(s);
    }
}

fn num(s: &str) -> u64 {
    let s = s.trim();
    match s.strip_prefix("0x") {
        Some(h) => u64::from_str_radix(h, 16),
        None => s.parse(),
    }
    .unwrap_or_else(|_| panic!("`{s}` is not a number"))
}

// ---------------------------------------------------------------- pass 1

/// Declares the module's types, so a body can name one declared after it.
fn declare(g: &mut Gen<'_>, root: &El) {
    for el in root.elems() {
        match el.name.as_str() {
            "xidtype" | "xidunion" => {
                let n = el.need("name");
                let path = camel(n);
                let kind = if el.name == "xidtype" {
                    Kind::Xid
                } else {
                    Kind::XidUnion
                };
                g.p.types.insert(n.into(), Ty { path, kind });
            }
            "enum" => {
                let n = el.need("name");
                let mut items = Vec::new();
                let mut mask = false;
                for it in el.elems() {
                    let v = it
                        .elems()
                        .next()
                        .unwrap_or_else(|| panic!("empty enum item"));
                    let val = match v.name.as_str() {
                        "value" => num(v.text.trim()),
                        "bit" => {
                            mask = true;
                            1u64 << num(v.text.trim())
                        }
                        other => panic!("`{other}` in an enum item"),
                    };
                    items.push((it.need("name").to_string(), val));
                }
                g.p.enums.insert(
                    n.into(),
                    EnumDef {
                        path: camel(n),
                        mask,
                        items,
                    },
                );
            }
            _ => {}
        }
    }
    // An enum named like a type takes `Enum`.
    let tys: BTreeSet<String> = g.p.types.values().map(|t| t.path.clone()).collect();
    let mut taken: BTreeSet<String> = BTreeSet::new();
    for el in root.elems() {
        if matches!(el.name.as_str(), "struct" | "union" | "typedef") {
            let n = el.attr("name").or(el.attr("newname")).unwrap_or_default();
            taken.insert(camel(n));
        }
    }
    for e in g.p.enums.values_mut() {
        if tys.contains(&e.path) || taken.contains(&e.path) {
            e.path.push_str("Enum");
        }
    }
    // Structs, unions and typedefs, in file order: each names only earlier ones.
    for el in root.elems() {
        match el.name.as_str() {
            "typedef" => {
                let t = g
                    .ty(el.need("oldname"))
                    .unwrap_or_else(|e| panic!("typedef: {e}"));
                g.p.types.insert(
                    el.need("newname").into(),
                    Ty {
                        path: camel(el.need("newname")),
                        kind: t.kind,
                    },
                );
            }
            "struct" | "union" => {
                let n = el.need("name");
                let size = match g.body(el, false) {
                    Ok(nodes) => {
                        let sizes: Option<Vec<usize>> = nodes.iter().map(Node::fixed).collect();
                        let has_align = nodes.iter().any(|n| matches!(n, Node::Align(_)));
                        match sizes {
                            Some(s) if !has_align => {
                                if el.name == "union" {
                                    Some(s.into_iter().max().unwrap_or(0))
                                } else {
                                    Some(s.into_iter().sum())
                                }
                            }
                            _ => None,
                        }
                    }
                    Err(_) => None,
                };
                let kind = if el.name == "union" {
                    Kind::Union(size.unwrap_or_else(|| panic!("union `{n}` of variable size")))
                } else {
                    Kind::Struct(size)
                };
                g.p.types.insert(
                    n.into(),
                    Ty {
                        path: camel(n),
                        kind,
                    },
                );
            }
            _ => {}
        }
    }
}

// ---------------------------------------------------------------- pass 2

fn gen_xid(g: &mut Gen<'_>, el: &El) {
    let n = camel(el.need("name"));
    g.claim(&n);
    let xml = el.need("name");
    let s = format!(
        "/// The `{xml}` resource id.\n\
         #[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]\n\
         pub struct {n}(pub u32);\n\
         impl<'b> Item<'b> for {n} {{\n    \
             fn read(bytes: &'b [u8]) -> Result<(Self, usize), Malformed> {{\n        \
                 fit(bytes, 4, Frame::Open)?;\n        \
                 Ok(({n}(r32(bytes, 0)), 4))\n    \
             }}\n\
         }}\n\n"
    );
    g.emit(&s);
}

fn gen_xidunion(g: &mut Gen<'_>, el: &El) {
    let n = camel(el.need("name"));
    g.claim(&n);
    let mut s = format!(
        "/// The `{}` resource id: an id of any of its member types, which the\n\
         /// wire does not tell apart.\n\
         #[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]\n\
         pub struct {n}(pub u32);\n\
         impl<'b> Item<'b> for {n} {{\n    \
             fn read(bytes: &'b [u8]) -> Result<(Self, usize), Malformed> {{\n        \
                 fit(bytes, 4, Frame::Open)?;\n        \
                 Ok(({n}(r32(bytes, 0)), 4))\n    \
             }}\n\
         }}\n",
        el.need("name")
    );
    for t in el.elems() {
        let ty = g
            .ty(t.text.trim())
            .unwrap_or_else(|e| panic!("xidunion: {e}"));
        let _ = writeln!(
            s,
            "impl From<{p}> for {n} {{\n    fn from(x: {p}) -> Self {{\n        {n}(x.0)\n    }}\n}}",
            p = ty.path
        );
    }
    s.push('\n');
    g.emit(&s);
}

fn gen_enum(g: &mut Gen<'_>, el: &El) {
    let d = g.enum_def(el.need("name"));
    g.claim(&d.path);
    let n = &d.path;
    let xml = el.need("name");
    let mut s = String::new();
    if d.mask {
        let _ = write!(
            s,
            "/// The `{xml}` mask.\n\
             #[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]\n\
             pub struct {n}(pub u32);\n\
             impl {n} {{\n"
        );
        let mut seen = BTreeSet::new();
        for (item, v) in &d.items {
            let c = screaming(item);
            if seen.insert(c.clone()) {
                let _ = writeln!(
                    s,
                    "    /// `{item}`.\n    pub const {c}: Self = Self({v:#x});"
                );
            }
        }
        s.push_str(
            "    /// Whether every bit of `other` is set here.\n    \
             pub fn contains(self, other: Self) -> bool {\n        \
                 self.0 & other.0 == other.0\n    \
             }\n    \
             /// The bits of both.\n    \
             pub fn union(self, other: Self) -> Self {\n        \
                 Self(self.0 | other.0)\n    \
             }\n\
             }\n\n",
        );
    } else {
        let _ = write!(
            s,
            "/// The `{xml}` values. A value the protocol does not name reads as\n\
             /// `Unknown`.\n\
             #[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]\n\
             pub enum {n} {{\n"
        );
        let mut from = String::new();
        let mut to = String::new();
        let mut seen_v = BTreeSet::new();
        let mut seen_n = BTreeSet::new();
        for (item, v) in &d.items {
            let c = camel(item);
            if !seen_n.insert(c.clone()) {
                continue;
            }
            let _ = writeln!(s, "    /// `{item}`, {v}.\n    {c},");
            let _ = writeln!(to, "            {n}::{c} => {v},");
            if seen_v.insert(*v) {
                let _ = writeln!(from, "            {v} => {n}::{c},");
            }
        }
        let _ = write!(
            s,
            "    /// A value the protocol does not name.\n    \
                 Unknown(u32),\n\
             }}\n\
             impl {n} {{\n    \
                 /// The value a wire word names.\n    \
                 pub fn from_wire(v: u32) -> Self {{\n        \
                     match v {{\n{from}            other => {n}::Unknown(other),\n        \
                     }}\n    \
                 }}\n    \
                 /// The wire word.\n    \
                 pub fn to_wire(self) -> u32 {{\n        \
                     match self {{\n{to}            {n}::Unknown(v) => v,\n        \
                     }}\n    \
                 }}\n\
             }}\n\n"
        );
    }
    g.emit(&s);
}

fn gen_typedef(g: &mut Gen<'_>, el: &El) {
    let n = camel(el.need("newname"));
    g.claim(&n);
    let old = g
        .ty(el.need("oldname"))
        .unwrap_or_else(|e| panic!("typedef: {e}"));
    let s = format!(
        "/// `{}`, carried as `{}`.\npub type {n} = {};\n\n",
        el.need("newname"),
        el.need("oldname"),
        old.path
    );
    g.emit(&s);
}

/// A slot of a fixed layout: a scalar or an array, at an offset.
struct Slot {
    name: String,
    ft: Ft,
    count: Option<usize>,
    off: usize,
}

/// Lays out nodes that do not depend on the data, from `start`.
fn fixed_layout(nodes: &[Node], start: usize) -> Option<(Vec<Slot>, usize)> {
    let mut off = start;
    let mut slots = Vec::new();
    for n in nodes {
        match n {
            Node::Field(name, ft) => {
                slots.push(Slot {
                    name: name.clone(),
                    ft: ft.clone(),
                    count: None,
                    off,
                });
                off += ft.wire.size()?;
            }
            Node::Pad(b) => off += b,
            Node::List(name, ft, Some(Expr::Value(c))) => {
                slots.push(Slot {
                    name: name.clone(),
                    ft: ft.clone(),
                    count: Some(*c as usize),
                    off,
                });
                off += ft.wire.size()? * *c as usize;
            }
            _ => return None,
        }
    }
    Some((slots, off))
}

fn slot_ty(s: &Slot) -> String {
    match s.count {
        Some(c) => format!("[{}; {c}]", s.ft.rust()),
        None => s.ft.rust(),
    }
}

fn slot_load(s: &Slot) -> String {
    match s.count {
        None => load(&s.ft, "b", &s.off.to_string()),
        Some(_) => {
            let size = s.ft.wire.size().unwrap_or(1);
            let at = format!("{} + i * {size}", s.off);
            format!("core::array::from_fn(|i| {})", load(&s.ft, "b", &at))
        }
    }
}

fn slot_store(s: &Slot) -> String {
    let f = format!("self.{}", s.name);
    match s.count {
        None => store(&s.ft, "b", &s.off.to_string(), &f),
        Some(_) => {
            let size = s.ft.wire.size().unwrap_or(1);
            let at = format!("{} + i * {size}", s.off);
            format!(
                "for (i, v) in {f}.iter().enumerate() {{ {} }}",
                store(&s.ft, "b", &at, "(*v)")
            )
        }
    }
}

/// How a decoder checks its bytes: a reply or a generic event is framed by
/// its length field, an event or an error is 32 bytes, a struct is what it
/// walks.
#[derive(Clone, Copy, PartialEq)]
enum Shape {
    Struct,
    Reply,
    Event(Option<u8>),
    Error(Option<u8>),
}

impl Shape {
    fn frame(self) -> &'static str {
        match self {
            Shape::Struct => "Frame::Open",
            _ => "Frame::Closed",
        }
    }
    fn prologue(self) -> String {
        match self {
            Shape::Struct => String::new(),
            Shape::Reply => "        let b = reply_frame(bytes)?;\n".into(),
            Shape::Event(code) => format!("        let b = event_frame(bytes, {code:?})?;\n"),
            Shape::Error(code) => format!("        let b = error_frame(bytes, {code:?})?;\n"),
        }
    }
}

/// Nodes with the header's bytes made explicit, as pads.
fn with_header(nodes: &[Node], shape: Shape, no_seq: bool) -> Vec<Node> {
    let one = |n: &Node| n.fixed() == Some(1) && !matches!(n, Node::Fd);
    let mut out = Vec::new();
    match shape {
        Shape::Struct => return nodes.to_vec(),
        Shape::Error(_) => {
            out.push(Node::Pad(4));
            out.extend_from_slice(nodes);
            return out;
        }
        Shape::Event(_) if no_seq => {
            out.push(Node::Pad(1));
            out.extend_from_slice(nodes);
            return out;
        }
        _ => {}
    }
    let after = if shape == Shape::Reply { 6 } else { 2 };
    match nodes.first() {
        Some(f) if one(f) => {
            out.push(Node::Pad(1));
            out.push(f.clone());
            out.push(Node::Pad(after));
            out.extend_from_slice(&nodes[1..]);
        }
        _ => {
            out.push(Node::Pad(2 + after));
            out.extend_from_slice(nodes);
        }
    }
    out
}

/// A type whose bytes do not depend on the data: a `Copy` value with public
/// fields.
fn gen_value(
    g: &mut Gen<'_>,
    name: &str,
    doc: &str,
    nodes: &[Node],
    shape: Shape,
) -> Result<(), Unsupported> {
    let (slots, size) = fixed_layout(nodes, 0).ok_or("not fixed")?;
    let float = slots.iter().any(|s| s.ft.float());
    let mut s = String::new();
    let derive = if float {
        "Clone, Copy, PartialEq, Debug"
    } else {
        "Clone, Copy, PartialEq, Eq, Debug"
    };
    let _ = writeln!(s, "/// {doc}\n#[derive({derive})]\npub struct {name} {{");
    for sl in &slots {
        let _ = writeln!(
            s,
            "    /// `{}`.\n    pub {}: {},",
            bare(&sl.name),
            sl.name,
            slot_ty(sl)
        );
    }
    let _ = writeln!(s, "}}\nimpl {name} {{");
    let _ = writeln!(s, "    pub(crate) const SIZE: usize = {size};");
    let _ = writeln!(
        s,
        "    pub(crate) fn load(b: &[u8]) -> Self {{\n        Self {{"
    );
    for sl in &slots {
        let _ = writeln!(s, "            {}: {},", sl.name, slot_load(sl));
    }
    let _ = writeln!(s, "        }}\n    }}");
    let _ = writeln!(s, "    pub(crate) fn store(&self, b: &mut [u8]) {{");
    for sl in &slots {
        let _ = writeln!(s, "        {}", slot_store(sl));
    }
    let _ = writeln!(s, "    }}");
    let _ = write!(
        s,
        "    /// Decodes one from the front of `bytes`.\n    \
             pub fn parse(bytes: &[u8]) -> Result<Self, Malformed> {{\n{}",
        shape.prologue()
    );
    if shape == Shape::Struct {
        s.push_str("        let b = bytes;\n");
    }
    let _ = writeln!(
        s,
        "        fit(b, Self::SIZE, {})?;\n        Ok(Self::load(b))\n    }}",
        shape.frame()
    );
    match shape {
        Shape::Struct => {
            let _ = writeln!(
                s,
                "    pub(crate) fn to_bytes(self) -> [u8; {size}] {{\n        \
                     let mut b = [0u8; {size}];\n        \
                     self.store(&mut b);\n        \
                     b\n    \
                 }}"
            );
        }
        Shape::Event(code) => {
            let c = code.map_or_else(|| "self.code".to_string(), |c| c.to_string());
            let _ = writeln!(
                s,
                "    /// Encodes it as the 32 bytes SendEvent carries; the sequence\n    \
                     /// number is the server's to fill.\n    \
                     pub fn encode(&self, out: &mut [u8; 32]) {{\n        \
                         *out = [0u8; 32];\n        \
                         out[0] = {c};\n        \
                         self.store(out);\n    \
                     }}"
            );
        }
        _ => {}
    }
    s.push_str("}\n");
    if shape == Shape::Struct {
        let _ = writeln!(
            s,
            "impl<'b> Item<'b> for {name} {{\n    \
                 fn read(bytes: &'b [u8]) -> Result<(Self, usize), Malformed> {{\n        \
                     Self::parse(bytes).map(|v| (v, Self::SIZE))\n    \
                 }}\n\
             }}"
        );
    }
    s.push('\n');
    g.emit(&s);
    Ok(())
}

/// A walking decoder's expression for a length, as `Option<u64>`.
fn count_expr(e: &Expr) -> String {
    match e {
        Expr::Field(f) => format!("Some(v_{})", bare(f)),
        Expr::Value(v) => format!("Some({v}u64)"),
        Expr::Op(op, a, b) => {
            let f = match op.as_str() {
                "+" => "l.checked_add(r)",
                "-" => "l.checked_sub(r)",
                "*" => "l.checked_mul(r)",
                "/" => "l.checked_div(r)",
                "&" => {
                    return format!(
                        "({}).and_then(|l| ({}).map(|r| l & r))",
                        count_expr(a),
                        count_expr(b)
                    );
                }
                "<<" => "u32::try_from(r).ok().and_then(|r| l.checked_shl(r))",
                other => panic!("operator `{other}`"),
            };
            format!(
                "({}).and_then(|l| ({}).and_then(|r| {f}))",
                count_expr(a),
                count_expr(b)
            )
        }
        Expr::Unop(op, a) => {
            assert!(op == "~", "unary `{op}`");
            format!("({}).map(|x| !x)", count_expr(a))
        }
        Expr::Popcount(a) => format!("({}).map(|x| u64::from(x.count_ones()))", count_expr(a)),
    }
}

/// A type whose bytes depend on the data: a view over them, checked whole
/// when it is made, with fixed fields by accessor and lists as iterators.
fn gen_view(
    g: &mut Gen<'_>,
    name: &str,
    doc: &str,
    nodes: &[Node],
    shape: Shape,
) -> Result<(), Unsupported> {
    let frame = shape.frame();
    let mut fields = String::new();
    let mut walk = String::new();
    let mut init = String::new();
    let mut acc = String::new();
    let mut known: Option<usize> = Some(0);
    let mut lists_seen: Vec<String> = Vec::new();
    walk.push_str("        let mut off: usize = 0;\n");
    if shape == Shape::Reply {
        walk.push_str("        let v_length = u64::from(r32(b, 4));\n");
    }
    for n in nodes {
        match n {
            Node::Pad(p) => {
                let _ = writeln!(walk, "        off += {p};");
                known = known.map(|k| k + p);
            }
            Node::Align(a) => {
                let _ = writeln!(
                    walk,
                    "        off = off.div_ceil({a}) * {a};\n        fit(b, off, {frame})?;"
                );
                known = known.map(|k| k.div_ceil(*a) * a);
            }
            Node::Field(f, ft) => {
                let size = ft.wire.size().ok_or("a field of variable size")?;
                let at = match known {
                    Some(k) => k.to_string(),
                    None => {
                        let _ = writeln!(fields, "    o_{}: usize,", bare(f));
                        let _ = writeln!(init, "            o_{}: o_{},", bare(f), bare(f));
                        let _ = writeln!(walk, "        let o_{} = off;", bare(f));
                        format!("self.o_{}", bare(f))
                    }
                };
                let _ = writeln!(walk, "        fit(b, off + {size}, {frame})?;");
                if let Some(p) = ft.wire.prim() {
                    let _ = writeln!(
                        walk,
                        "        let v_{} = u64::from({});",
                        bare(f),
                        rd(p, "b", "off")
                    );
                }
                let _ = writeln!(walk, "        off += {size};");
                known = known.map(|k| k + size);
                let _ = writeln!(
                    acc,
                    "    /// `{}`.\n    pub fn {f}(&self) -> {} {{\n        let b = self.bytes;\n        {}\n    }}",
                    bare(f),
                    ft.rust(),
                    load(ft, "b", &at)
                );
            }
            Node::List(l, ft, len) => {
                let lb = bare(l);
                let count = match len {
                    Some(e) => format!(
                        "usize::try_from(({}).ok_or(Malformed::BadLength)?).map_err(|_| Malformed::BadLength)?",
                        count_expr(e)
                    ),
                    None => {
                        let size = ft.wire.size().ok_or("an unbounded list of variable size")?;
                        format!("b.len().saturating_sub(off) / {size}")
                    }
                };
                let _ = writeln!(walk, "        let n_{lb}: usize = {count};");
                let _ = writeln!(walk, "        let o_{lb} = off;");
                match ft.wire.size() {
                    Some(size) => {
                        let _ = writeln!(
                            walk,
                            "        off = n_{lb}.checked_mul({size}).and_then(|n| n.checked_add(off)).ok_or(Malformed::BadLength)?;\n        fit(b, off, {frame})?;"
                        );
                    }
                    None => {
                        let _ = writeln!(
                            walk,
                            "        for _ in 0..n_{lb} {{\n            \
                                 let (_, used) = within(b, off, {frame}, <{} as Item>::read)?;\n            \
                                 off += used;\n        \
                             }}",
                            ft.wire.path
                        );
                    }
                }
                let _ = writeln!(walk, "        let e_{lb} = off;");
                let _ = writeln!(
                    fields,
                    "    o_{lb}: usize,\n    e_{lb}: usize,\n    n_{lb}: usize,"
                );
                let _ = writeln!(
                    init,
                    "            o_{lb},\n            e_{lb},\n            n_{lb},"
                );
                known = None;
                lists_seen.push(lb.clone());
                if ft.wire.is_byte() && matches!(ft.view, View::Base) {
                    let _ = writeln!(
                        acc,
                        "    /// `{lb}`.\n    pub fn {l}(&self) -> &'b [u8] {{\n        \
                             self.bytes.get(self.o_{lb}..self.e_{lb}).unwrap_or(&[])\n    }}"
                    );
                } else {
                    let et = match ft.wire.kind {
                        Kind::Struct(None) => format!("{}<'b>", ft.wire.path),
                        _ => ft.wire.path.clone(),
                    };
                    let _ = writeln!(
                        acc,
                        "    /// `{lb}`.\n    pub fn {l}(&self) -> List<'b, {et}> {{\n        \
                             List::new(self.bytes.get(self.o_{lb}..self.e_{lb}).unwrap_or(&[]), self.n_{lb})\n    }}"
                    );
                }
            }
            Node::ExprField(..) | Node::Switch(..) => {
                return Err("switch or exprfield in a view".into());
            }
            Node::Fd => return Err("fd".into()),
        }
    }
    let mut s = String::new();
    let _ = writeln!(
        s,
        "/// {doc}\n#[derive(Clone, Copy, Debug)]\npub struct {name}<'b> {{\n    bytes: &'b [u8],\n{fields}}}"
    );
    let _ = writeln!(s, "impl<'b> {name}<'b> {{");
    let _ = writeln!(
        s,
        "    fn walk(bytes: &'b [u8]) -> Result<(Self, usize), Malformed> {{\n{}{}{walk}        \
             Ok((Self {{\n            bytes: b,\n{init}        }}, off))\n    }}",
        shape.prologue(),
        if shape == Shape::Struct {
            "        let b = bytes;\n"
        } else {
            ""
        }
    );
    let _ = writeln!(
        s,
        "    /// Decodes one from the front of `bytes`, checking every list.\n    \
             pub fn parse(bytes: &'b [u8]) -> Result<Self, Malformed> {{\n        \
                 Self::walk(bytes).map(|(v, _)| v)\n    }}"
    );
    s.push_str(&acc);
    s.push_str("}\n");
    if shape == Shape::Struct {
        let _ = writeln!(
            s,
            "impl<'b> Item<'b> for {name}<'b> {{\n    \
                 fn read(bytes: &'b [u8]) -> Result<(Self, usize), Malformed> {{\n        \
                     Self::walk(bytes)\n    }}\n}}"
        );
    }
    s.push('\n');
    g.emit(&s);
    Ok(())
}

/// The decoder for a struct, reply, event or error, by its shape.
fn gen_decoder(
    g: &mut Gen<'_>,
    name: &str,
    doc: &str,
    nodes: &[Node],
    shape: Shape,
    no_seq: bool,
) -> Result<bool, Unsupported> {
    let full = with_header(nodes, shape, no_seq);
    if fixed_layout(&full, 0).is_some() {
        gen_value(g, name, doc, &full, shape)?;
        register(g, name, shape, false);
        Ok(false)
    } else {
        if matches!(shape, Shape::Event(_) | Shape::Error(_)) {
            return Err("an event or error of variable size".into());
        }
        gen_view(g, name, doc, &full, shape)?;
        register(g, name, shape, true);
        Ok(true)
    }
}

/// A union: its bytes, read as each of its members.
fn gen_union(g: &mut Gen<'_>, el: &El) -> Result<(), Unsupported> {
    let n = camel(el.need("name"));
    let nodes = g.body(el, false)?;
    let ty = g.ty(el.need("name"))?;
    let Kind::Union(size) = ty.kind else {
        return Err("union".into());
    };
    let mut s = format!(
        "/// The `{}` union: its {size} bytes, read as each member.\n\
         #[derive(Clone, Copy, PartialEq, Eq, Debug)]\n\
         pub struct {n}(pub [u8; {size}]);\n\
         impl {n} {{\n    \
             pub(crate) const SIZE: usize = {size};\n    \
             pub(crate) fn load(b: &[u8]) -> Self {{\n        \
                 Self(core::array::from_fn(|i| r8(b, i)))\n    \
             }}\n    \
             pub(crate) fn store(&self, b: &mut [u8]) {{\n        \
                 for (i, v) in self.0.iter().enumerate() {{ w8(b, i, *v); }}\n    \
             }}\n    \
             pub(crate) fn to_bytes(self) -> [u8; {size}] {{\n        \
                 self.0\n    \
             }}\n",
        el.need("name")
    );
    for node in &nodes {
        let sl = match fixed_layout(std::slice::from_ref(node), 0) {
            Some((mut v, _)) if v.len() == 1 => v.remove(0),
            _ => return Err("union member".into()),
        };
        let m = &sl.name;
        let mb = bare(m);
        let t = slot_ty(&sl);
        let _ = writeln!(
            s,
            "    /// The bytes as `{mb}`.\n    pub fn {m}(&self) -> {t} {{\n        let b = &self.0;\n        {}\n    }}",
            slot_load(&sl)
        );
        let st = slot_store(&sl).replace(&format!("self.{m}"), "v");
        let _ = writeln!(
            s,
            "    /// The union holding `{mb}`.\n    pub fn from_{mb}(v: {t}) -> Self {{\n        \
                 let mut a = [0u8; {size}];\n        let b = &mut a[..];\n        {}\n        Self(a)\n    }}",
            st.replace("(*v)", "(*x)").replace("(i, v)", "(i, x)")
        );
    }
    s.push_str("}\n\n");
    g.emit(&s);
    Ok(())
}

/// A request's struct and encoder.
fn gen_request(g: &mut Gen<'_>, el: &El, ext: bool) -> Result<(), Unsupported> {
    let name = camel(el.need("name"));
    let opcode = num(el.need("opcode"));
    let nodes = g.body(el, true)?;
    // Length fields a list names alone, and mask fields a value list reads,
    // are computed from what they describe.
    let mut computed: BTreeMap<String, String> = BTreeMap::new();
    let mut implicit: BTreeSet<String> = BTreeSet::new();
    for n in &nodes {
        match n {
            Node::List(l, ft, len) => {
                if ft.wire.size().is_none() {
                    return Err("a request list of variable-size elements".into());
                }
                match len {
                    Some(Expr::Field(f)) => {
                        computed.insert(snake(f), format!("self.{l}.len()"));
                    }
                    None => {
                        implicit.insert(format!("{}_len", bare(l)));
                    }
                    _ => {}
                }
            }
            Node::Switch(sw, mask, _) => {
                computed.insert(mask.clone(), format!("self.{sw}.mask()"));
            }
            _ => {}
        }
    }
    let reply = el.elems().find(|k| k.name == "reply");
    let mut life = false;
    let mut fields = String::new();
    let mut extra = String::new();
    for n in &nodes {
        match n {
            Node::Field(f, ft) if !computed.contains_key(f) => {
                let _ = writeln!(
                    fields,
                    "    /// `{}`.\n    pub {f}: {},",
                    bare(f),
                    ft.rust()
                );
            }
            Node::List(l, ft, len) => {
                let t = ft.rust();
                match len {
                    Some(Expr::Value(c)) => {
                        let _ =
                            writeln!(fields, "    /// `{}`.\n    pub {l}: [{t}; {c}],", bare(l));
                    }
                    _ => {
                        life = true;
                        let _ = writeln!(fields, "    /// `{}`.\n    pub {l}: &'a [{t}],", bare(l));
                    }
                }
            }
            Node::Switch(sw, _, cases) => {
                let vl = format!("{name}{}", camel(sw));
                let _ = writeln!(
                    fields,
                    "    /// `{}`: the values present, each with its bit.\n    pub {sw}: {vl},",
                    bare(sw)
                );
                let mut st = format!(
                    "/// The values a `{name}` may carry; each one present sets its bit.\n\
                     #[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]\n\
                     pub struct {vl} {{\n"
                );
                let mut mask = String::new();
                let mut put = String::new();
                for (bit, f, ft) in cases {
                    let _ = writeln!(
                        st,
                        "    /// `{}`.\n    pub {f}: Option<{}>,",
                        bare(f),
                        ft.rust()
                    );
                    let _ = writeln!(mask, "        if self.{f}.is_some() {{ m |= {bit:#x}; }}");
                    let size = ft.wire.size().unwrap_or(4);
                    let body = match ft.wire.kind {
                        Kind::Struct(_) | Kind::Union(_) => "out.put(&v.to_bytes());".to_string(),
                        _ => format!("out.put(&{}.to_le_bytes());", ft.word("v")),
                    };
                    let _ = writeln!(
                        put,
                        "        if let Some(v) = self.{f} {{ n += {size}; if let Some(out) = out.as_mut() {{ {body} }} }}"
                    );
                }
                let _ = write!(
                    st,
                    "}}\nimpl {vl} {{\n    \
                         pub(crate) fn mask(&self) -> u64 {{\n        \
                             let mut m = 0u64;\n{mask}        m\n    }}\n    \
                         pub(crate) fn put(&self, mut out: Option<&mut Outbox>) -> usize {{\n        \
                             let mut n = 0usize;\n{put}        n\n    }}\n\
                     }}\n\n"
                );
                extra.push_str(&st);
                g.claim(&vl);
            }
            _ => {}
        }
    }
    g.claim(&name);
    let lt = if life { "<'a>" } else { "" };
    let mut s = extra;
    let xml = el.need("name");
    let _ = writeln!(
        s,
        "/// The `{xml}` request.\n#[derive(Clone, Copy, Debug)]\npub struct {name}{lt} {{\n{fields}}}"
    );
    // The encoder: the header, then the body in order.
    let (first, rest): (Option<&Node>, &[Node]) = match nodes.first() {
        Some(f) if !ext && f.fixed() == Some(1) && !matches!(f, Node::Fd) => (Some(f), &nodes[1..]),
        _ => (None, &nodes[..]),
    };
    let mut pre = String::new();
    for (f, src) in &computed {
        let ft = nodes
            .iter()
            .find_map(|n| match n {
                Node::Field(x, ft) if x == f => Some(ft.clone()),
                _ => None,
            })
            .ok_or_else(|| format!("length `{f}` is not a field"))?;
        let w = ft.wire.prim().ok_or("a length of a struct type")?.word();
        let _ = writeln!(
            pre,
            "        let {} = {w}::try_from({src}).map_err(|_| TooLong)?;",
            bare(f)
        );
    }
    // The unsigned word a scalar node writes.
    let word = |n: &Node| -> Result<Option<String>, Unsupported> {
        Ok(match n {
            Node::Field(f, ft) if computed.contains_key(f) => Some(bare(f)),
            Node::Field(f, ft) => match ft.wire.kind {
                Kind::Struct(_) | Kind::Union(_) => None,
                _ => Some(ft.word(&format!("self.{f}"))),
            },
            Node::ExprField(_, ft, e) => {
                let mut ex = count_expr(e);
                for i in &implicit {
                    let l = i.trim_end_matches("_len");
                    ex = ex.replace(
                        &format!("Some(v_{i})"),
                        &format!("Some(self.{l}.len() as u64)"),
                    );
                }
                if ex.contains("v_") {
                    return Err("exprfield over a field".into());
                }
                let p = ft.wire.prim().ok_or("exprfield of a struct type")?;
                let v = format!("({ex}).unwrap_or(0)");
                Some(format!("({v} as {})", p.word()))
            }
            _ => None,
        })
    };
    let value = |n: &Node| -> Result<String, Unsupported> {
        Ok(match n {
            Node::Pad(p) => format!("out.pad({p});"),
            Node::Align(a) => format!("out.align(&frame, {a});"),
            Node::Field(f, _) | Node::ExprField(f, _, _) => match word(n)? {
                Some(w) => format!("out.put(&{w}.to_le_bytes());"),
                None => format!("out.put(&self.{f}.to_bytes());"),
            },
            Node::List(l, ft, len) => match ft.wire.kind {
                Kind::Struct(_) | Kind::Union(_) => {
                    format!("for &x in self.{l}.iter() {{ out.put(&x.to_bytes()); }}")
                }
                Kind::Prim(Prim::U8) if matches!(ft.view, View::Base) => match len {
                    Some(Expr::Value(_)) => format!("out.put(&self.{l});"),
                    _ => format!("out.put(self.{l});"),
                },
                _ => format!(
                    "for &x in self.{l}.iter() {{ out.put(&{}.to_le_bytes()); }}",
                    ft.word("x")
                ),
            },
            Node::Switch(sw, _, _) => format!("self.{sw}.put(Some(out));"),
            Node::Fd => String::new(),
        })
    };
    let size_of = |n: &Node| -> String {
        match n {
            Node::Pad(p) => format!("size += {p};"),
            Node::Align(a) => format!("size = size.div_ceil({a}) * {a};"),
            Node::List(l, ft, _) => {
                format!("size += self.{l}.len() * {};", ft.wire.size().unwrap_or(0))
            }
            Node::Switch(sw, _, _) => format!("size += self.{sw}.put(None);"),
            other => format!("size += {};", other.fixed().unwrap_or(0)),
        }
    };
    let mut body = String::new();
    let mut size = String::from(if rest.is_empty() {
        "        let size: usize = 4;\n"
    } else {
        "        let mut size: usize = 4;\n"
    });
    for n in rest {
        let _ = writeln!(size, "        {}", size_of(n));
        let v = value(n)?;
        if !v.is_empty() {
            let _ = writeln!(body, "        {v}");
        }
    }
    let b1 = match first {
        Some(Node::Pad(_)) | None if !ext => "0u8".to_string(),
        Some(n) => word(n)?.ok_or("a struct in the header's data byte")?,
        None => "Self::MINOR.0".to_string(),
    };
    let (b0, doc) = if ext {
        (
            "major.0".to_string(),
            "/// `major` is the extension's major opcode, from QueryExtension.",
        )
    } else {
        (
            format!("{opcode}u8"),
            "/// A core request carries its own opcode, so `major` is ignored.",
        )
    };
    let fds = nodes.iter().filter(|n| matches!(n, Node::Fd)).count();
    let reply_ty = match reply {
        None => "()".to_string(),
        Some(_) => format!("{name}Reply<'b>"),
    };
    let mut imp = format!(
        "impl{lt} Request for {name}{lt} {{\n    \
             const MINOR: MinorOpcode = MinorOpcode({opcode});\n    \
             type Reply<'b> = REPLY;\n    \
             {doc}\n    \
             fn encode(&self, out: &mut Outbox, major: MajorOpcode) -> Result<Encoded, TooLong> {{\n"
    );
    if !ext {
        imp.push_str("        let _ = major;\n");
    }
    let _ = write!(
        imp,
        "{pre}{size}        let frame = out.frame(size)?;\n        \
             out.header(&frame, {b0}, {b1});\n{body}        \
             out.end(&frame);\n        \
             Ok(Encoded {{ fds: FdCount({fds}) }})\n    \
         }}\n\
         }}\n"
    );
    let mut replies = String::new();
    if let Some(r) = reply {
        let rn = format!("{name}Reply");
        g.claim(&rn);
        let rnodes = g.body(r, false)?;
        let saved = std::mem::take(&mut g.p.out);
        let view = gen_decoder(
            g,
            &rn,
            &format!("The reply to `{xml}`."),
            &rnodes,
            Shape::Reply,
            false,
        )?;
        replies = std::mem::replace(&mut g.p.out, saved);
        if !view {
            imp = imp.replace("REPLY", &rn);
        }
    }
    let imp = imp.replace("REPLY", &reply_ty);
    s.push_str(&imp);
    s.push('\n');
    s.push_str(&replies);
    g.emit(&s);
    Ok(())
}

fn generate(module: &str, root: &El, done: &Done) -> Proto {
    let mut imports: Vec<String> = root
        .elems()
        .filter(|e| e.name == "import")
        .map(|e| e.text.trim().to_string())
        .collect();
    imports.sort();
    let mut g = Gen {
        done,
        p: Proto {
            module: module.into(),
            imports,
            types: BTreeMap::new(),
            enums: BTreeMap::new(),
            names: BTreeSet::new(),
            out: String::new(),
            skipped: Vec::new(),
            decoders: Vec::new(),
        },
    };
    for imp in g.p.imports.clone() {
        assert!(
            done.contains_key(&imp),
            "{module} imports `{imp}`, which comes later"
        );
        let _ = writeln!(g.p.out, "#[allow(unused_imports)]\nuse super::{imp};");
    }
    let ext = root.attr("extension-xname");
    if let Some(x) = ext {
        let _ = write!(
            g.p.out,
            "/// The name QueryExtension takes.\npub const XNAME: &[u8] = b\"{x}\";\n\
             /// The version this module is generated from.\npub const MAJOR_VERSION: u32 = {};\n\
             /// The version this module is generated from.\npub const MINOR_VERSION: u32 = {};\n\n",
            root.need("major-version"),
            root.need("minor-version")
        );
    }
    declare(&mut g, root);
    let events: BTreeMap<String, &El> = root
        .elems()
        .filter(|e| e.name == "event")
        .map(|e| (e.need("name").to_string(), e))
        .collect();
    let errors: BTreeMap<String, &El> = root
        .elems()
        .filter(|e| e.name == "error")
        .map(|e| (e.need("name").to_string(), e))
        .collect();
    for el in root.elems() {
        let xml = el.attr("name").unwrap_or_default().to_string();
        let r: Result<(), Unsupported> = match el.name.as_str() {
            "import" => Ok(()),
            "xidtype" => {
                gen_xid(&mut g, el);
                Ok(())
            }
            "xidunion" => {
                gen_xidunion(&mut g, el);
                Ok(())
            }
            "enum" => {
                gen_enum(&mut g, el);
                Ok(())
            }
            "typedef" => {
                gen_typedef(&mut g, el);
                Ok(())
            }
            "struct" => {
                let n = camel(&xml);
                g.claim(&n);
                g.body(el, false).and_then(|nodes| {
                    gen_decoder(
                        &mut g,
                        &n,
                        &format!("The `{xml}` struct."),
                        &nodes,
                        Shape::Struct,
                        false,
                    )
                    .map(|_| ())
                })
            }
            "union" => gen_union(&mut g, el).inspect(|_| {
                let n = camel(&xml);
                g.claim(&n);
            }),
            "request" => gen_request(&mut g, el, ext.is_some()),
            "event" | "eventcopy" => {
                let src = if el.name == "event" {
                    el
                } else {
                    events
                        .get(el.need("ref"))
                        .copied()
                        .unwrap_or_else(|| panic!("eventcopy of an unknown event"))
                };
                if src.attr("xge") == Some("true") {
                    Err("a generic event".into())
                } else {
                    let n = format!("{}Event", camel(&xml));
                    let number = num(el.need("number")) as u8;
                    let code = if ext.is_some() { None } else { Some(number) };
                    let no_seq = src.attr("no-sequence-number") == Some("true");
                    g.body(src, false).and_then(|nodes| {
                        let saved = std::mem::take(&mut g.p.out);
                        let r = gen_decoder(
                            &mut g,
                            &n,
                            &format!("The `{xml}` event."),
                            &nodes,
                            Shape::Event(code),
                            no_seq,
                        );
                        let body = std::mem::replace(&mut g.p.out, saved);
                        r.map(|_| {
                            g.claim(&n);
                            g.emit(&body);
                            g.emit(&format!(
                                "impl {n} {{\n    /// The event's number{}.\n    pub const NUMBER: u8 = {number};\n}}\n\n",
                                if ext.is_some() { ", from the extension's first event" } else { "" }
                            ));
                        })
                    })
                }
            }
            "error" | "errorcopy" => {
                let src = if el.name == "error" {
                    el
                } else {
                    errors
                        .get(el.need("ref"))
                        .copied()
                        .unwrap_or_else(|| panic!("errorcopy of an unknown error"))
                };
                let n = format!("{}Error", camel(&xml));
                let number = num(el.need("number")) as u8;
                let code = if ext.is_some() { None } else { Some(number) };
                g.body(src, false).and_then(|nodes| {
                    let saved = std::mem::take(&mut g.p.out);
                    let r = gen_decoder(&mut g, &n, &format!("The `{xml}` error."), &nodes, Shape::Error(code), false);
                    let body = std::mem::replace(&mut g.p.out, saved);
                    r.map(|_| {
                        g.claim(&n);
                        g.emit(&body);
                        g.emit(&format!(
                            "impl {n} {{\n    /// The error's code{}.\n    pub const NUMBER: u8 = {number};\n}}\n\n",
                            if ext.is_some() { ", from the extension's first error" } else { "" }
                        ));
                    })
                })
            }
            other => panic!("{module}: `<{other}>` is not a top-level element"),
        };
        if let Err(why) = r {
            g.p.skipped.push(format!("{module}::{}", camel(&xml)));
            let _ = writeln!(g.p.out, "// Not generated: `{xml}` ({why}).\n");
        }
    }
    let mut reg = String::from("#[cfg(test)]\npub(crate) const DECODERS: &[Decoder] = &[\n");
    for d in &g.p.decoders {
        let _ = writeln!(reg, "    {d},");
    }
    reg.push_str("];\n");
    g.emit(&reg);
    g.p
}

/// Lists a decoder for the truncation property: its name, the bytes that
/// make its header its own, and a run that answers the bytes it used.
fn register(g: &mut Gen<'_>, name: &str, shape: Shape, view: bool) {
    let head = match shape {
        Shape::Struct | Shape::Event(None) => "&[]".to_string(),
        Shape::Reply => "&[1]".to_string(),
        Shape::Event(Some(c)) => format!("&[{c}]"),
        Shape::Error(Some(c)) => format!("&[0, {c}]"),
        Shape::Error(None) => "&[0]".to_string(),
    };
    let run = match (shape, view) {
        (Shape::Struct, false) => format!("|b| {name}::parse(b).map(|_| {name}::SIZE)"),
        (Shape::Struct, true) => format!("|b| {name}::walk(b).map(|(_, n)| n)"),
        (Shape::Reply, _) => format!("|b| {name}::parse(b).map(|_| reply_len(b))"),
        _ => format!("|b| {name}::parse(b).map(|_| 32)"),
    };
    g.p.decoders.push(format!(
        "Decoder {{ name: \"{}::{name}\", head: {head}, run: {run} }}",
        g.p.module
    ));
}

fn main() {
    let out_dir = env::var("OUT_DIR").expect("OUT_DIR");
    let dir = Path::new("protocols");
    let mut done = BTreeMap::new();
    let mut skipped = Vec::new();
    println!("cargo:rerun-if-changed=build.rs");
    for (module, file) in FILES {
        let path = dir.join(file);
        println!("cargo:rerun-if-changed={}", path.display());
        let xml = fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        let root = parse_xml(&xml, file);
        let p = generate(module, &root, &done);
        fs::write(Path::new(&out_dir).join(format!("{module}.rs")), &p.out)
            .unwrap_or_else(|e| panic!("{module}.rs: {e}"));
        skipped.extend(p.skipped);
        done.insert(module.to_string(), (p.types, p.enums));
    }
    let mut s = String::from("&[\n");
    for k in &skipped {
        let _ = writeln!(s, "    \"{k}\",");
    }
    s.push(']');
    fs::write(Path::new(&out_dir).join("skipped.rs"), s).expect("skipped.rs");
}
