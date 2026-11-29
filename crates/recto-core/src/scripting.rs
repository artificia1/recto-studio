use crate::model::types::{CanvasElement, ProjectState, ShapeElement, TextElement};
use serde_json::Value;
use std::collections::HashMap;

const MAX_SCRIPT_OPS: usize = 25_000;
const MAX_SCRIPT_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone)]
pub struct ScriptResult {
    pub logs: Vec<String>,
    pub state: ProjectState,
}

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Ident(String),
    Str(String),
    Num(f64),
    Bool(bool),
    Null,
    Undefined,
    Let,
    Const,
    Var,
    If,
    Else,
    For,
    Of,
    Import,
    Export,
    Semi,
    Comma,
    Dot,
    LBrace,
    RBrace,
    LParen,
    RParen,
    LBracket,
    RBracket,
    Assign,
    EqEq,
    EqEqEq,
    NotEq,
    NotEqEq,
    Plus,
    PlusPlus,
    Minus,
    MinusMinus,
    Star,
    Slash,
    Percent,
    Lt,
    Le,
    Gt,
    Ge,
    AndAnd,
    OrOr,
    QuestionQuestion,
    Bang,
    Colon,
}

fn tokenize(input: &str) -> Result<Vec<Tok>, String> {
    if input.len() > MAX_SCRIPT_BYTES {
        return Err("Script exceeds 64 KiB limit.".into());
    }
    let mut out = Vec::new();
    let chars: Vec<char> = input.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let ch = chars[i];
        if ch.is_whitespace() {
            i += 1;
            continue;
        }
        if ch == '/' && i + 1 < chars.len() && chars[i + 1] == '/' {
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
            continue;
        }
        if ch == '/' && i + 1 < chars.len() && chars[i + 1] == '*' {
            i += 2;
            while i + 1 < chars.len() && !(chars[i] == '*' && chars[i + 1] == '/') {
                i += 1;
            }
            i += 2;
            continue;
        }
        if ch == '\'' || ch == '"' || ch == '`' {
            let quote = ch;
            i += 1;
            let mut s = String::new();
            while i < chars.len() && chars[i] != quote {
                if chars[i] == '\\' && i + 1 < chars.len() {
                    i += 1;
                    match chars[i] {
                        'n' => s.push('\n'),
                        'r' => s.push('\r'),
                        't' => s.push('\t'),
                        c => s.push(c),
                    }
                } else {
                    s.push(chars[i]);
                }
                i += 1;
            }
            if i >= chars.len() {
                return Err("Unterminated string literal.".into());
            }
            i += 1;
            out.push(Tok::Str(s));
            continue;
        }
        if ch.is_ascii_digit() {
            let start = i;
            while i < chars.len() && (chars[i].is_ascii_digit() || chars[i] == '.') {
                i += 1;
            }
            let raw: String = chars[start..i].iter().collect();
            let n: f64 = raw.parse().map_err(|_| format!("Invalid number: {raw}"))?;
            out.push(Tok::Num(n));
            continue;
        }
        if ch.is_ascii_alphabetic() || ch == '_' || ch == '$' {
            let start = i;
            while i < chars.len()
                && (chars[i].is_ascii_alphanumeric() || chars[i] == '_' || chars[i] == '$')
            {
                i += 1;
            }
            let word: String = chars[start..i].iter().collect();
            out.push(match word.as_str() {
                "let" => Tok::Let,
                "const" => Tok::Const,
                "var" => Tok::Var,
                "if" => Tok::If,
                "else" => Tok::Else,
                "for" => Tok::For,
                "of" => Tok::Of,
                "import" => Tok::Import,
                "export" => Tok::Export,
                "true" => Tok::Bool(true),
                "false" => Tok::Bool(false),
                "null" => Tok::Null,
                "undefined" => Tok::Undefined,
                _ => Tok::Ident(word),
            });
            continue;
        }
        let next = chars.get(i + 1).copied();
        let next2 = chars.get(i + 2).copied();
        match (ch, next, next2) {
            ('=', Some('='), Some('=')) => {
                out.push(Tok::EqEqEq);
                i += 3;
            }
            ('!', Some('='), Some('=')) => {
                out.push(Tok::NotEqEq);
                i += 3;
            }
            ('=', Some('='), _) => {
                out.push(Tok::EqEq);
                i += 2;
            }
            ('!', Some('='), _) => {
                out.push(Tok::NotEq);
                i += 2;
            }
            ('<', Some('='), _) => {
                out.push(Tok::Le);
                i += 2;
            }
            ('>', Some('='), _) => {
                out.push(Tok::Ge);
                i += 2;
            }
            ('&', Some('&'), _) => {
                out.push(Tok::AndAnd);
                i += 2;
            }
            ('|', Some('|'), _) => {
                out.push(Tok::OrOr);
                i += 2;
            }
            ('?', Some('?'), _) => {
                out.push(Tok::QuestionQuestion);
                i += 2;
            }
            ('+', Some('+'), _) => {
                out.push(Tok::PlusPlus);
                i += 2;
            }
            ('-', Some('-'), _) => {
                out.push(Tok::MinusMinus);
                i += 2;
            }
            (';', _, _) => {
                out.push(Tok::Semi);
                i += 1;
            }
            (',', _, _) => {
                out.push(Tok::Comma);
                i += 1;
            }
            ('.', _, _) => {
                out.push(Tok::Dot);
                i += 1;
            }
            ('{', _, _) => {
                out.push(Tok::LBrace);
                i += 1;
            }
            ('}', _, _) => {
                out.push(Tok::RBrace);
                i += 1;
            }
            ('(', _, _) => {
                out.push(Tok::LParen);
                i += 1;
            }
            (')', _, _) => {
                out.push(Tok::RParen);
                i += 1;
            }
            ('[', _, _) => {
                out.push(Tok::LBracket);
                i += 1;
            }
            (']', _, _) => {
                out.push(Tok::RBracket);
                i += 1;
            }
            ('=', _, _) => {
                out.push(Tok::Assign);
                i += 1;
            }
            ('+', _, _) => {
                out.push(Tok::Plus);
                i += 1;
            }
            ('-', _, _) => {
                out.push(Tok::Minus);
                i += 1;
            }
            ('*', _, _) => {
                out.push(Tok::Star);
                i += 1;
            }
            ('/', _, _) => {
                out.push(Tok::Slash);
                i += 1;
            }
            ('%', _, _) => {
                out.push(Tok::Percent);
                i += 1;
            }
            ('<', _, _) => {
                out.push(Tok::Lt);
                i += 1;
            }
            ('>', _, _) => {
                out.push(Tok::Gt);
                i += 1;
            }
            ('!', _, _) => {
                out.push(Tok::Bang);
                i += 1;
            }
            (':', _, _) => {
                out.push(Tok::Colon);
                i += 1;
            }
            _ => return Err(format!("Unsupported token '{ch}'.")),
        }
    }
    Ok(out)
}

#[derive(Debug, Clone)]
enum Expr {
    Val(Value),
    Ident(String),
    Array(Vec<Expr>),
    Object(Vec<(String, Expr)>),
    Member {
        obj: Box<Expr>,
        prop: String,
    },
    Index {
        obj: Box<Expr>,
        idx: Box<Expr>,
    },
    Call {
        callee: Box<Expr>,
        args: Vec<Expr>,
    },
    Binary {
        op: Tok,
        left: Box<Expr>,
        right: Box<Expr>,
    },
    Unary {
        op: Tok,
        arg: Box<Expr>,
    },
    Assign {
        name: String,
        val: Box<Expr>,
    },
    Update {
        name: String,
        inc: bool,
        prefix: bool,
    },
}

#[derive(Debug, Clone)]
enum Stmt {
    Empty,
    Expr(Expr),
    VarDecl {
        name: String,
        mutable: bool,
        init: Option<Expr>,
    },
    Block(Vec<Stmt>),
    If {
        test: Expr,
        cons: Box<Stmt>,
        alt: Option<Box<Stmt>>,
    },
    ForOf {
        name: String,
        mutable: bool,
        iter: Expr,
        body: Box<Stmt>,
    },
}

struct Parser {
    toks: Vec<Tok>,
    pos: usize,
}

impl Parser {
    fn peek(&self) -> Option<&Tok> {
        self.toks.get(self.pos)
    }
    fn next(&mut self) -> Option<Tok> {
        let t = self.toks.get(self.pos).cloned();
        if t.is_some() {
            self.pos += 1;
        }
        t
    }
    fn expect(&mut self, expected: &Tok) -> Result<(), String> {
        if self.peek() == Some(expected) {
            self.pos += 1;
            Ok(())
        } else {
            Err(format!("Expected {expected:?}, got {:?}", self.peek()))
        }
    }
    fn parse_program(&mut self) -> Result<Vec<Stmt>, String> {
        let mut stmts = Vec::new();
        while self.peek().is_some() {
            if matches!(self.peek(), Some(Tok::Import | Tok::Export)) {
                return Err("Modules are unavailable in scripts.".into());
            }
            stmts.push(self.parse_stmt()?);
        }
        Ok(stmts)
    }
    fn parse_stmt(&mut self) -> Result<Stmt, String> {
        match self.peek() {
            Some(Tok::Semi) => {
                self.next();
                Ok(Stmt::Empty)
            }
            Some(Tok::LBrace) => {
                self.next();
                let mut body = Vec::new();
                while self.peek().is_some() && self.peek() != Some(&Tok::RBrace) {
                    body.push(self.parse_stmt()?);
                }
                self.expect(&Tok::RBrace)?;
                Ok(Stmt::Block(body))
            }
            Some(Tok::Let | Tok::Const | Tok::Var) => {
                let decl = self.parse_var_decl()?;
                if self.peek() == Some(&Tok::Semi) {
                    self.next();
                }
                Ok(decl)
            }
            Some(Tok::If) => {
                self.next();
                self.expect(&Tok::LParen)?;
                let test = self.parse_expr()?;
                self.expect(&Tok::RParen)?;
                let cons = Box::new(self.parse_stmt()?);
                let alt = if self.peek() == Some(&Tok::Else) {
                    self.next();
                    Some(Box::new(self.parse_stmt()?))
                } else {
                    None
                };
                Ok(Stmt::If { test, cons, alt })
            }
            Some(Tok::For) => {
                self.next();
                self.expect(&Tok::LParen)?;
                let mutable = match self.next() {
                    Some(Tok::Const) => false,
                    Some(Tok::Let | Tok::Var) => true,
                    _ => return Err("Use for (const item of anArray).".into()),
                };
                let Some(Tok::Ident(name)) = self.next() else {
                    return Err("Use for (const item of anArray).".into());
                };
                self.expect(&Tok::Of)?;
                let iter = self.parse_expr()?;
                self.expect(&Tok::RParen)?;
                let body = Box::new(self.parse_stmt()?);
                Ok(Stmt::ForOf {
                    name,
                    mutable,
                    iter,
                    body,
                })
            }
            _ => {
                let expr = self.parse_expr()?;
                if self.peek() == Some(&Tok::Semi) {
                    self.next();
                }
                Ok(Stmt::Expr(expr))
            }
        }
    }
    fn parse_var_decl(&mut self) -> Result<Stmt, String> {
        let mutable = !matches!(self.next(), Some(Tok::Const));
        let Some(Tok::Ident(name)) = self.next() else {
            return Err("Use simple variable names.".into());
        };
        let init = if self.peek() == Some(&Tok::Assign) {
            self.next();
            Some(self.parse_expr()?)
        } else {
            None
        };
        Ok(Stmt::VarDecl {
            name,
            mutable,
            init,
        })
    }
    fn parse_expr(&mut self) -> Result<Expr, String> {
        let left = self.parse_or()?;
        if self.peek() == Some(&Tok::Assign) {
            self.next();
            let Expr::Ident(name) = left else {
                return Err("Only local variable assignment is allowed. Use updateElement for document changes.".into());
            };
            let val = Box::new(self.parse_expr()?);
            return Ok(Expr::Assign { name, val });
        }
        Ok(left)
    }
    fn parse_or(&mut self) -> Result<Expr, String> {
        let mut node = self.parse_and()?;
        while matches!(self.peek(), Some(Tok::OrOr | Tok::QuestionQuestion)) {
            let op = self.next().unwrap();
            let right = self.parse_and()?;
            node = Expr::Binary {
                op,
                left: Box::new(node),
                right: Box::new(right),
            };
        }
        Ok(node)
    }
    fn parse_and(&mut self) -> Result<Expr, String> {
        let mut node = self.parse_eq()?;
        while self.peek() == Some(&Tok::AndAnd) {
            let op = self.next().unwrap();
            let right = self.parse_eq()?;
            node = Expr::Binary {
                op,
                left: Box::new(node),
                right: Box::new(right),
            };
        }
        Ok(node)
    }
    fn parse_eq(&mut self) -> Result<Expr, String> {
        let mut node = self.parse_cmp()?;
        while matches!(
            self.peek(),
            Some(Tok::EqEq | Tok::EqEqEq | Tok::NotEq | Tok::NotEqEq)
        ) {
            let op = self.next().unwrap();
            let right = self.parse_cmp()?;
            node = Expr::Binary {
                op,
                left: Box::new(node),
                right: Box::new(right),
            };
        }
        Ok(node)
    }
    fn parse_cmp(&mut self) -> Result<Expr, String> {
        let mut node = self.parse_add()?;
        while matches!(self.peek(), Some(Tok::Lt | Tok::Le | Tok::Gt | Tok::Ge)) {
            let op = self.next().unwrap();
            let right = self.parse_add()?;
            node = Expr::Binary {
                op,
                left: Box::new(node),
                right: Box::new(right),
            };
        }
        Ok(node)
    }
    fn parse_add(&mut self) -> Result<Expr, String> {
        let mut node = self.parse_mul()?;
        while matches!(self.peek(), Some(Tok::Plus | Tok::Minus)) {
            let op = self.next().unwrap();
            let right = self.parse_mul()?;
            node = Expr::Binary {
                op,
                left: Box::new(node),
                right: Box::new(right),
            };
        }
        Ok(node)
    }
    fn parse_mul(&mut self) -> Result<Expr, String> {
        let mut node = self.parse_unary()?;
        while matches!(self.peek(), Some(Tok::Star | Tok::Slash | Tok::Percent)) {
            let op = self.next().unwrap();
            let right = self.parse_unary()?;
            node = Expr::Binary {
                op,
                left: Box::new(node),
                right: Box::new(right),
            };
        }
        Ok(node)
    }
    fn parse_unary(&mut self) -> Result<Expr, String> {
        match self.peek() {
            Some(Tok::Bang | Tok::Minus) => {
                let op = self.next().unwrap();
                Ok(Expr::Unary {
                    op,
                    arg: Box::new(self.parse_unary()?),
                })
            }
            Some(Tok::PlusPlus | Tok::MinusMinus) => {
                let inc = self.next() == Some(Tok::PlusPlus);
                let Some(Tok::Ident(name)) = self.next() else {
                    return Err("Only local counters can be updated.".into());
                };
                Ok(Expr::Update {
                    name,
                    inc,
                    prefix: true,
                })
            }
            _ => self.parse_postfix(),
        }
    }
    fn parse_postfix(&mut self) -> Result<Expr, String> {
        let mut node = self.parse_primary()?;
        loop {
            match self.peek() {
                Some(Tok::Dot) => {
                    self.next();
                    let prop = match self.next() {
                        Some(Tok::Ident(id)) => id,
                        _ => return Err("Expected property name.".into()),
                    };
                    node = Expr::Member {
                        obj: Box::new(node),
                        prop,
                    };
                }
                Some(Tok::LBracket) => {
                    self.next();
                    let idx = self.parse_expr()?;
                    self.expect(&Tok::RBracket)?;
                    node = Expr::Index {
                        obj: Box::new(node),
                        idx: Box::new(idx),
                    };
                }
                Some(Tok::LParen) => {
                    self.next();
                    let mut args = Vec::new();
                    if self.peek() != Some(&Tok::RParen) {
                        loop {
                            args.push(self.parse_expr()?);
                            if self.peek() == Some(&Tok::Comma) {
                                self.next();
                                if self.peek() == Some(&Tok::RParen) {
                                    break;
                                }
                            } else {
                                break;
                            }
                        }
                    }
                    self.expect(&Tok::RParen)?;
                    node = Expr::Call {
                        callee: Box::new(node),
                        args,
                    };
                }
                Some(Tok::PlusPlus | Tok::MinusMinus) => {
                    let inc = self.next() == Some(Tok::PlusPlus);
                    let Expr::Ident(name) = node else {
                        return Err("Only local counters can be updated.".into());
                    };
                    node = Expr::Update {
                        name,
                        inc,
                        prefix: false,
                    };
                }
                _ => break,
            }
        }
        Ok(node)
    }
    fn parse_primary(&mut self) -> Result<Expr, String> {
        match self.next() {
            Some(Tok::Num(n)) => Ok(Expr::Val(serde_json::json!(n))),
            Some(Tok::Str(s)) => Ok(Expr::Val(Value::String(s))),
            Some(Tok::Bool(b)) => Ok(Expr::Val(Value::Bool(b))),
            Some(Tok::Null | Tok::Undefined) => Ok(Expr::Val(Value::Null)),
            Some(Tok::Ident(s)) => Ok(Expr::Ident(s)),
            Some(Tok::LParen) => {
                let expr = self.parse_expr()?;
                self.expect(&Tok::RParen)?;
                Ok(expr)
            }
            Some(Tok::LBracket) => {
                let mut items = Vec::new();
                while self.peek().is_some() && self.peek() != Some(&Tok::RBracket) {
                    items.push(self.parse_expr()?);
                    if self.peek() == Some(&Tok::Comma) {
                        self.next();
                    } else {
                        break;
                    }
                }
                self.expect(&Tok::RBracket)?;
                Ok(Expr::Array(items))
            }
            Some(Tok::LBrace) => {
                let mut fields = Vec::new();
                while self.peek().is_some() && self.peek() != Some(&Tok::RBrace) {
                    let key = match self.next() {
                        Some(Tok::Ident(k) | Tok::Str(k)) => k,
                        _ => return Err("Object properties must have literal names.".into()),
                    };
                    let val = if self.peek() == Some(&Tok::Colon) {
                        self.next();
                        self.parse_expr()?
                    } else {
                        Expr::Ident(key.clone())
                    };
                    fields.push((key, val));
                    if self.peek() == Some(&Tok::Comma) {
                        self.next();
                    } else {
                        break;
                    }
                }
                self.expect(&Tok::RBrace)?;
                Ok(Expr::Object(fields))
            }
            other => Err(format!("Unexpected token: {other:?}")),
        }
    }
}

struct Slot {
    val: Value,
    mutable: bool,
}

struct Scope {
    vars: HashMap<String, Slot>,
    parent: Option<Box<Scope>>,
}

impl Scope {
    fn new(parent: Option<Scope>) -> Self {
        Self {
            vars: HashMap::new(),
            parent: parent.map(Box::new),
        }
    }
    fn define(&mut self, name: String, val: Value, mutable: bool) {
        self.vars.insert(name, Slot { val, mutable });
    }
    fn get(&self, name: &str) -> Result<Value, String> {
        if let Some(s) = self.vars.get(name) {
            return Ok(s.val.clone());
        }
        if let Some(p) = &self.parent {
            return p.get(name);
        }
        Err(format!("{name} is not defined."))
    }
    fn set(&mut self, name: &str, val: Value) -> Result<Value, String> {
        if let Some(s) = self.vars.get_mut(name) {
            if !s.mutable {
                return Err(format!("Cannot reassign const {name}."));
            }
            s.val = val.clone();
            return Ok(val);
        }
        if let Some(p) = &mut self.parent {
            return p.set(name, val);
        }
        Err(format!("{name} is not defined."))
    }
}

fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|x| x != 0.0 && !x.is_nan()),
        Value::String(s) => !s.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

fn format_val(v: &Value) -> String {
    match v {
        Value::Null => "null".into(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                i.to_string()
            } else if let Some(u) = n.as_u64() {
                u.to_string()
            } else if let Some(f) = n.as_f64() {
                if f.is_finite() && f.fract() == 0.0 && f.abs() < 9_007_199_254_740_992.0 {
                    format!("{}", f as i64)
                } else {
                    f.to_string()
                }
            } else {
                n.to_string()
            }
        }
        Value::String(s) => s.clone(),
        other => serde_json::to_string(other).unwrap_or_default(),
    }
}

pub fn run_user_script(code: &str, initial_state: &ProjectState) -> Result<ScriptResult, String> {
    let toks = tokenize(code)?;
    let mut parser = Parser { toks, pos: 0 };
    let program = parser.parse_program()?;

    let mut state = initial_state.clone();
    let mut logs = Vec::new();
    let mut ops = 0usize;
    let mut root = Scope::new(None);
    for builtin in ["getState", "log", "updateElement", "addElement", "Math"] {
        root.define(
            builtin.into(),
            Value::String(format!("__builtin:{builtin}")),
            false,
        );
    }

    fn tick(ops: &mut usize) -> Result<(), String> {
        *ops += 1;
        if *ops > MAX_SCRIPT_OPS {
            Err("Script execution limit reached (possible infinite loop).".into())
        } else {
            Ok(())
        }
    }

    fn eval_expr(
        expr: &Expr,
        scope: &mut Scope,
        state: &mut ProjectState,
        logs: &mut Vec<String>,
        ops: &mut usize,
    ) -> Result<Value, String> {
        tick(ops)?;
        match expr {
            Expr::Val(v) => Ok(v.clone()),
            Expr::Ident(name) => scope.get(name),
            Expr::Array(items) => {
                let mut out = Vec::with_capacity(items.len());
                for item in items {
                    out.push(eval_expr(item, scope, state, logs, ops)?);
                }
                Ok(Value::Array(out))
            }
            Expr::Object(fields) => {
                let mut map = serde_json::Map::new();
                for (k, v) in fields {
                    map.insert(k.clone(), eval_expr(v, scope, state, logs, ops)?);
                }
                Ok(Value::Object(map))
            }
            Expr::Member { obj, prop } => {
                if let Expr::Ident(id) = obj.as_ref() {
                    if id == "Math" {
                        return Ok(Value::String(format!("__math:{prop}")));
                    }
                }
                let val = eval_expr(obj, scope, state, logs, ops)?;
                Ok(match &val {
                    Value::Object(map) => map.get(prop).cloned().unwrap_or(Value::Null),
                    Value::Array(arr) if prop == "length" => serde_json::json!(arr.len()),
                    Value::String(s) if prop == "length" => serde_json::json!(s.chars().count()),
                    _ => Value::Null,
                })
            }
            Expr::Index { obj, idx } => {
                let val = eval_expr(obj, scope, state, logs, ops)?;
                let key = eval_expr(idx, scope, state, logs, ops)?;
                Ok(match (&val, &key) {
                    (Value::Array(arr), Value::Number(n)) => n
                        .as_f64()
                        .filter(|&x| x >= 0.0)
                        .and_then(|x| arr.get(x as usize))
                        .cloned()
                        .unwrap_or(Value::Null),
                    (Value::Object(map), Value::String(k)) => {
                        map.get(k).cloned().unwrap_or(Value::Null)
                    }
                    _ => Value::Null,
                })
            }
            Expr::Call { callee, args } => {
                let mut eval_args = Vec::with_capacity(args.len());
                for a in args {
                    eval_args.push(eval_expr(a, scope, state, logs, ops)?);
                }
                if let Expr::Ident(fn_name) = callee.as_ref() {
                    match fn_name.as_str() {
                        "getState" => {
                            return serde_json::to_value(&*state).map_err(|e| e.to_string())
                        }
                        "log" => {
                            let line = eval_args
                                .iter()
                                .map(format_val)
                                .collect::<Vec<_>>()
                                .join(" ");
                            logs.push(line);
                            return Ok(Value::Null);
                        }
                        "updateElement" => {
                            let id = eval_args.first().and_then(Value::as_str).unwrap_or("");
                            let patch = eval_args.get(1).and_then(Value::as_object);
                            if let Some(patch) = patch {
                                for sp in &mut state.spreads {
                                    for el in &mut sp.elements {
                                        if el.id() == id {
                                            if let Ok(mut el_val) = serde_json::to_value(&*el) {
                                                if let Some(obj) = el_val.as_object_mut() {
                                                    for (k, v) in patch {
                                                        obj.insert(k.clone(), v.clone());
                                                    }
                                                }
                                                if let Ok(updated) =
                                                    serde_json::from_value::<CanvasElement>(el_val)
                                                {
                                                    *el = updated;
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                            return Ok(Value::Null);
                        }
                        "addElement" => {
                            let page_idx =
                                eval_args.first().and_then(Value::as_u64).unwrap_or(0) as usize;
                            let kind = eval_args.get(1).and_then(Value::as_str).unwrap_or("text");
                            if !state.spreads.is_empty() {
                                let target_idx = if page_idx < state.spreads.len() {
                                    page_idx
                                } else {
                                    0
                                };
                                let sp = &mut state.spreads[target_idx];
                                let page_id = sp
                                    .pages
                                    .first()
                                    .map(|p| p.id.clone())
                                    .unwrap_or_else(|| "page-1".into());
                                let new_id = format!("script-el-{}", sp.elements.len() + 1);
                                let new_el = match kind {
                                    "shape" => CanvasElement::from(ShapeElement {
                                        id: new_id,
                                        page_id,
                                        width: 50.0,
                                        height: 50.0,
                                        ..Default::default()
                                    }),
                                    _ => CanvasElement::from(TextElement {
                                        id: new_id,
                                        page_id,
                                        width: 80.0,
                                        height: 24.0,
                                        text: "Script Text".into(),
                                        ..Default::default()
                                    }),
                                };
                                sp.elements.push(new_el);
                            }
                            return Ok(Value::Null);
                        }
                        _ => {}
                    }
                }
                if let Expr::Member { obj, prop } = callee.as_ref() {
                    if let Expr::Ident(id) = obj.as_ref() {
                        if id == "Math" {
                            let n = eval_args.first().and_then(Value::as_f64).unwrap_or(0.0);
                            let res = match prop.as_str() {
                                "round" => n.round(),
                                "floor" => n.floor(),
                                "ceil" => n.ceil(),
                                "abs" => n.abs(),
                                "min" => eval_args
                                    .iter()
                                    .filter_map(Value::as_f64)
                                    .reduce(f64::min)
                                    .unwrap_or(f64::INFINITY),
                                "max" => eval_args
                                    .iter()
                                    .filter_map(Value::as_f64)
                                    .reduce(f64::max)
                                    .unwrap_or(f64::NEG_INFINITY),
                                _ => return Err(format!("Unsupported Math.{prop}.")),
                            };
                            return Ok(serde_json::json!(res));
                        }
                    }
                    let target = eval_expr(obj, scope, state, logs, ops)?;
                    if let (Value::String(s), "includes") = (&target, prop.as_str()) {
                        let pat = eval_args.first().and_then(Value::as_str).unwrap_or("");
                        return Ok(Value::Bool(s.contains(pat)));
                    }
                    if let (Value::String(s), "toUpperCase") = (&target, prop.as_str()) {
                        return Ok(Value::String(s.to_uppercase()));
                    }
                    if let (Value::String(s), "toLowerCase") = (&target, prop.as_str()) {
                        return Ok(Value::String(s.to_lowercase()));
                    }
                }
                Err("Function calls are limited to Recto script APIs.".into())
            }
            Expr::Binary { op, left, right } => {
                match op {
                    Tok::AndAnd => {
                        let l = eval_expr(left, scope, state, logs, ops)?;
                        return if !truthy(&l) {
                            Ok(l)
                        } else {
                            eval_expr(right, scope, state, logs, ops)
                        };
                    }
                    Tok::OrOr => {
                        let l = eval_expr(left, scope, state, logs, ops)?;
                        return if truthy(&l) {
                            Ok(l)
                        } else {
                            eval_expr(right, scope, state, logs, ops)
                        };
                    }
                    Tok::QuestionQuestion => {
                        let l = eval_expr(left, scope, state, logs, ops)?;
                        return if !l.is_null() {
                            Ok(l)
                        } else {
                            eval_expr(right, scope, state, logs, ops)
                        };
                    }
                    _ => {}
                }
                let l = eval_expr(left, scope, state, logs, ops)?;
                let r = eval_expr(right, scope, state, logs, ops)?;
                match op {
                    Tok::EqEq | Tok::EqEqEq => Ok(Value::Bool(l == r)),
                    Tok::NotEq | Tok::NotEqEq => Ok(Value::Bool(l != r)),
                    Tok::Plus => match (&l, &r) {
                        (Value::Number(a), Value::Number(b)) => Ok(serde_json::json!(
                            a.as_f64().unwrap_or(0.0) + b.as_f64().unwrap_or(0.0)
                        )),
                        _ => Ok(Value::String(format!(
                            "{}{}",
                            format_val(&l),
                            format_val(&r)
                        ))),
                    },
                    Tok::Minus
                    | Tok::Star
                    | Tok::Slash
                    | Tok::Percent
                    | Tok::Lt
                    | Tok::Le
                    | Tok::Gt
                    | Tok::Ge => {
                        let a = l.as_f64().ok_or("Expected numeric operand")?;
                        let b = r.as_f64().ok_or("Expected numeric operand")?;
                        Ok(match op {
                            Tok::Minus => serde_json::json!(a - b),
                            Tok::Star => serde_json::json!(a * b),
                            Tok::Slash => serde_json::json!(a / b),
                            Tok::Percent => serde_json::json!(a % b),
                            Tok::Lt => Value::Bool(a < b),
                            Tok::Le => Value::Bool(a <= b),
                            Tok::Gt => Value::Bool(a > b),
                            Tok::Ge => Value::Bool(a >= b),
                            _ => Value::Null,
                        })
                    }
                    _ => Err("Unsupported binary operator.".into()),
                }
            }
            Expr::Unary { op, arg } => {
                let v = eval_expr(arg, scope, state, logs, ops)?;
                match op {
                    Tok::Bang => Ok(Value::Bool(!truthy(&v))),
                    Tok::Minus => Ok(serde_json::json!(-v
                        .as_f64()
                        .ok_or("Unsupported unary operator.")?)),
                    _ => Err("Unsupported unary operator.".into()),
                }
            }
            Expr::Assign { name, val } => {
                let v = eval_expr(val, scope, state, logs, ops)?;
                scope.set(name, v)
            }
            Expr::Update { name, inc, prefix } => {
                let cur = scope
                    .get(name)?
                    .as_f64()
                    .ok_or("Counter must be numeric.")?;
                let next = cur + if *inc { 1.0 } else { -1.0 };
                scope.set(name, serde_json::json!(next))?;
                Ok(serde_json::json!(if *prefix { next } else { cur }))
            }
        }
    }

    fn exec_stmt(
        stmt: &Stmt,
        scope: &mut Scope,
        state: &mut ProjectState,
        logs: &mut Vec<String>,
        ops: &mut usize,
    ) -> Result<(), String> {
        tick(ops)?;
        match stmt {
            Stmt::Empty => Ok(()),
            Stmt::Expr(e) => {
                eval_expr(e, scope, state, logs, ops)?;
                Ok(())
            }
            Stmt::VarDecl {
                name,
                mutable,
                init,
            } => {
                let val = match init {
                    Some(e) => eval_expr(e, scope, state, logs, ops)?,
                    None => Value::Null,
                };
                scope.define(name.clone(), val, *mutable);
                Ok(())
            }
            Stmt::Block(stmts) => {
                let parent = std::mem::replace(scope, Scope::new(None));
                let mut inner = Scope::new(Some(parent));
                let res = (|| -> Result<(), String> {
                    for s in stmts {
                        exec_stmt(s, &mut inner, state, logs, ops)?;
                    }
                    Ok(())
                })();
                *scope = *inner.parent.unwrap();
                res
            }
            Stmt::If { test, cons, alt } => {
                let cond = eval_expr(test, scope, state, logs, ops)?;
                if truthy(&cond) {
                    exec_stmt(cons, scope, state, logs, ops)
                } else if let Some(alt_s) = alt {
                    exec_stmt(alt_s, scope, state, logs, ops)
                } else {
                    Ok(())
                }
            }
            Stmt::ForOf {
                name,
                mutable,
                iter,
                body,
            } => {
                let Value::Array(items) = eval_expr(iter, scope, state, logs, ops)? else {
                    return Err("for..of target must be an array.".into());
                };
                for item in items {
                    let parent = std::mem::replace(scope, Scope::new(None));
                    let mut iter_scope = Scope::new(Some(parent));
                    iter_scope.define(name.clone(), item, *mutable);
                    let res = exec_stmt(body, &mut iter_scope, state, logs, ops);
                    *scope = *iter_scope.parent.unwrap();
                    res?;
                }
                Ok(())
            }
        }
    }

    for stmt in &program {
        exec_stmt(stmt, &mut root, &mut state, &mut logs, &mut ops)?;
    }
    Ok(ScriptResult { logs, state })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::defaults::initial_editorial_state;

    #[test]
    fn executes_bounded_script_and_rejects_imports() {
        let state = initial_editorial_state();
        let res = run_user_script(
            r#"
            const doc = getState();
            let count = 0;
            for (const sp of doc.spreads) {
                count++;
            }
            log("spreads:", count);
            "#,
            &state,
        )
        .unwrap();
        assert_eq!(res.logs, vec!["spreads: 2"]);
        assert!(run_user_script("import fs from 'fs';", &state).is_err());
    }
}
