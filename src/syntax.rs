use std::collections::{BTreeMap, HashSet};

use crate::value::Type;
use crate::{Error, Result, Value};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Loc {
    pub line: usize,
    pub column: usize,
}

impl Loc {
    pub fn error(self, message: impl Into<String>) -> Error {
        Error::Source {
            line: self.line,
            column: self.column,
            message: message.into(),
        }
    }
}

pub struct Program {
    pub constants: BTreeMap<String, (Value, Type)>,
    pub functions: BTreeMap<String, Function>,
    pub plans: Vec<Plan>,
}

pub struct Function {
    pub params: Vec<(String, Option<Type>)>,
    pub result: Option<Type>,
    pub body: Expr,
}

pub struct Plan {
    pub at: Loc,
    pub name: String,
    pub params: Vec<(String, Type)>,
    pub statements: Vec<Statement>,
    pub result: Outcome,
}

pub enum Outcome {
    Return(Expr),
    Offer(Loc, String, Type, Expr),
}

pub struct Statement {
    pub at: Loc,
    pub kind: Stmt,
}

pub enum Stmt {
    Dimension(String, Type, bool),
    Let(String, Expr),
    Where(Expr),
    Ask(String, Vec<(String, Type)>, Expr, u64),
    Invent(String, Vec<Expr>, Type, u64),
    Keep(Expr, String, usize),
    Shadow(String, Expr),
}

pub struct Expr {
    pub at: Loc,
    pub kind: ExprKind,
}

pub enum ExprKind {
    Literal(Value),
    Name(String),
    Tuple(Vec<Expr>),
    Record(Vec<(String, Expr)>),
    Field(Box<Expr>, String),
    Call(Box<Expr>, Vec<Expr>),
    Lambda(String, Box<Expr>),
    Unary(String, Box<Expr>),
    Binary(String, Box<Expr>, Box<Expr>),
    If(Box<Expr>, Box<Expr>, Box<Expr>),
}

#[derive(Clone, Copy)]
struct Token<'a> {
    at: Loc,
    offset: usize,
    text: &'a str,
}

fn lex(source: &str) -> Result<Vec<Token<'_>>> {
    let mut tokens = Vec::new();
    let mut at = Loc { line: 1, column: 1 };
    let mut offset = 0;
    while offset < source.len() {
        let rest = &source[offset..];
        let first = rest.as_bytes()[0];
        let len = match first {
            b'\n' => {
                at.line += 1;
                at.column = 1;
                offset += 1;
                continue;
            }
            b' ' | b'\r' | b'\t' => {
                at.column += 1;
                offset += 1;
                continue;
            }
            b'#' | b'/' if first == b'#' || rest.starts_with("//") => {
                let count = rest.find('\n').unwrap_or(rest.len());
                offset += count;
                at.column += count;
                continue;
            }
            b'a'..=b'z' | b'A'..=b'Z' | b'_' => rest
                .bytes()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == b'_')
                .count(),
            b'0'..=b'9' => rest.bytes().take_while(u8::is_ascii_digit).count(),
            _ if ["..", "->", "=>", "==", "!=", "<=", ">=", "&&", "||"]
                .iter()
                .any(|op| rest.starts_with(op)) =>
            {
                2
            }
            _ if b"{}(),:;.!+-*/%=<>".contains(&first) => 1,
            _ => {
                return Err(at.error(format!(
                    "unexpected character {:?}",
                    rest.chars().next().unwrap()
                )));
            }
        };
        tokens.push(Token {
            at,
            offset,
            text: &rest[..len],
        });
        offset += len;
        at.column += len;
    }
    tokens.push(Token {
        at,
        offset,
        text: "",
    });
    Ok(tokens)
}

pub fn parse(source: &str) -> Result<Program> {
    Parser {
        source,
        tokens: lex(source)?,
        pos: 0,
        types: BTreeMap::from([("Bool".into(), Type::Bool), ("Bit".into(), Type::Int(0, 1))]),
    }
    .program()
}

struct Parser<'a> {
    source: &'a str,
    tokens: Vec<Token<'a>>,
    pos: usize,
    types: BTreeMap<String, Type>,
}

fn identifier(s: &str) -> bool {
    s.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
}

impl<'a> Parser<'a> {
    fn token(&self) -> Token<'a> {
        self.tokens[self.pos]
    }

    fn peek(&self) -> &'a str {
        self.token().text
    }

    fn advance(&mut self) -> &'a str {
        let text = self.peek();
        if !text.is_empty() {
            self.pos += 1;
        }
        text
    }

    fn eat(&mut self, text: &str) -> bool {
        if self.peek() == text {
            self.advance();
            true
        } else {
            false
        }
    }

    fn expected(&self, what: &str) -> Error {
        let found = if self.peek().is_empty() {
            "end of input".to_string()
        } else {
            format!("'{}'", self.peek())
        };
        self.token()
            .at
            .error(format!("expected {what}, found {found}"))
    }

    fn expect(&mut self, text: &str) -> Result<()> {
        if self.eat(text) {
            Ok(())
        } else {
            Err(self.expected(&format!("'{text}'")))
        }
    }

    fn name(&mut self) -> Result<String> {
        if !identifier(self.peek())
            || matches!(
                self.peek(),
                "true"
                    | "false"
                    | "if"
                    | "then"
                    | "else"
                    | "not"
                    | "and"
                    | "or"
                    | "xor"
                    | "plan"
                    | "enum"
                    | "type"
                    | "fn"
                    | "return"
                    | "offer"
                    | "when"
                    | "as"
                    | "ask"
                    | "invent"
                    | "keep"
                    | "shadow"
                    | "draw"
                    | "where"
                    | "hidden"
                    | "let"
            )
        {
            return Err(self.expected("an identifier"));
        }
        Ok(self.advance().to_owned())
    }

    fn integer(&mut self) -> Result<i64> {
        let negative = self.eat("-");
        let n: i64 = self
            .peek()
            .parse()
            .map_err(|_| self.expected("an integer"))?;
        self.advance();
        Ok(if negative { -n } else { n })
    }

    fn positive(&mut self) -> Result<u64> {
        let n = self
            .peek()
            .parse::<u64>()
            .ok()
            .filter(|&n| n > 0)
            .ok_or_else(|| self.expected("a positive integer"))?;
        self.advance();
        Ok(n)
    }

    fn list<T>(
        &mut self,
        end: &str,
        mut item: impl FnMut(&mut Self) -> Result<T>,
    ) -> Result<Vec<T>> {
        let mut items = Vec::new();
        while !self.eat(end) {
            items.push(item(self)?);
            if !self.eat(",") {
                self.expect(end)?;
                break;
            }
        }
        Ok(items)
    }

    fn named_list<T>(
        &mut self,
        end: &str,
        mut item: impl FnMut(&mut Self) -> Result<T>,
    ) -> Result<Vec<(String, T)>> {
        let mut names = HashSet::new();
        self.list(end, |p| {
            let at = p.token().at;
            let name = p.name()?;
            if !names.insert(name.clone()) {
                return Err(at.error(format!("duplicate name '{name}'")));
            }
            Ok((name, item(p)?))
        })
    }

    fn ty(&mut self, depth: usize) -> Result<Type> {
        if depth > 48 {
            return Err(Error::Limit("type nesting is too deep".into()));
        }
        let at = self.token().at;
        let mut ty = if self.eat("{") {
            let fields = self.named_list("}", |p| {
                p.expect(":")?;
                p.ty(depth + 1)
            })?;
            Type::Record(fields)
        } else if self.eat("(") {
            let mut types = self.list(")", |p| p.ty(depth + 1))?;
            if types.len() == 1 {
                types.remove(0)
            } else {
                Type::Tuple(types)
            }
        } else if identifier(self.peek()) {
            let name = self.advance();
            self.types
                .get(name)
                .cloned()
                .ok_or_else(|| at.error(format!("unknown type '{name}'")))?
        } else {
            let low = self.integer()?;
            self.expect("..")?;
            let high = self.integer()?;
            if low > high {
                return Err(at.error("an inclusive range must be nonempty"));
            }
            Type::Int(low, high)
        };
        if self.eat("->") {
            ty = Type::Table(Box::new(ty), Box::new(self.ty(depth + 1)?));
        }
        if depth == 0 {
            ty.check_size()?;
        }
        Ok(ty)
    }

    fn params(&mut self) -> Result<Vec<(String, Type)>> {
        if !self.eat("(") {
            return Ok(Vec::new());
        }
        self.named_list(")", |p| {
            p.expect(":")?;
            p.ty(0)
        })
    }

    fn program(mut self) -> Result<Program> {
        let mut program = Program {
            constants: BTreeMap::new(),
            functions: BTreeMap::new(),
            plans: Vec::new(),
        };
        let mut definitions = HashSet::new();
        while !self.peek().is_empty() {
            let at = self.token().at;
            if !matches!(self.peek(), "enum" | "type" | "fn" | "plan") {
                return Err(self.expected("enum, type, fn or plan"));
            }
            let kind = self.advance();
            let name = self.name()?;
            if !definitions.insert(name.clone()) || self.types.contains_key(&name) {
                return Err(at.error(format!("duplicate definition '{name}'")));
            }
            match kind {
                "enum" => {
                    self.expect("{")?;
                    let names = self.list("}", Self::name)?;
                    if names.is_empty() {
                        return Err(at.error("an enum must have members"));
                    }
                    let ty = Type::Enum(name.clone(), names.clone().into());
                    for member in names {
                        if !definitions.insert(member.clone()) {
                            return Err(at.error(format!("duplicate enum member '{member}'")));
                        }
                        program
                            .constants
                            .insert(member.clone(), (Value::Symbol(member), ty.clone()));
                    }
                    self.types.insert(name, ty);
                }
                "type" => {
                    self.expect("=")?;
                    let ty = self.ty(0)?;
                    self.types.insert(name, ty);
                }
                "fn" => {
                    self.expect("(")?;
                    let params = self.named_list(")", |p| {
                        if p.eat(":") {
                            Ok(Some(p.ty(0)?))
                        } else {
                            Ok(None)
                        }
                    })?;
                    let result = if self.eat("->") {
                        Some(self.ty(0)?)
                    } else {
                        None
                    };
                    self.expect("=")?;
                    let body = self.expr()?;
                    program.functions.insert(
                        name,
                        Function {
                            params,
                            result,
                            body,
                        },
                    );
                }
                "plan" => program.plans.push(self.plan(name)?),
                _ => unreachable!(),
            }
            self.eat(";");
        }
        Ok(program)
    }

    fn plan(&mut self, name: String) -> Result<Plan> {
        let at = self.token().at;
        let params = self.params()?;
        self.expect("{")?;
        let mut statements = Vec::new();
        let mut names = HashSet::new();
        let result = loop {
            let at = self.token().at;
            if self.eat("return") {
                break Outcome::Return(self.expr()?);
            }
            if self.eat("offer") {
                let id = self.name()?;
                self.expect(":")?;
                let ty = self.ty(0)?;
                self.expect("when")?;
                break Outcome::Offer(at, id, ty, self.expr()?);
            }
            let kind = match self.peek() {
                "hidden" | "draw" => {
                    let draw = self.advance() == "draw";
                    let id = self.name()?;
                    self.expect(":")?;
                    Stmt::Dimension(id, self.ty(0)?, draw)
                }
                "let" => {
                    self.advance();
                    let id = self.name()?;
                    self.expect("=")?;
                    Stmt::Let(id, self.expr()?)
                }
                "where" => {
                    self.advance();
                    Stmt::Where(self.expr()?)
                }
                "ask" | "invent" => {
                    let invent = self.advance() == "invent";
                    let id = self.name()?;
                    if !names.insert(id.clone()) {
                        return Err(at.error(format!("duplicate question '{id}'")));
                    }
                    if invent {
                        self.expect("(")?;
                        let args = self.list(")", Self::expr)?;
                        self.expect("->")?;
                        let ty = self.ty(0)?;
                        Stmt::Invent(id, args, ty, self.cost()?)
                    } else {
                        let params = self.params()?;
                        self.expect("=")?;
                        Stmt::Ask(id, params, self.expr()?, self.cost()?)
                    }
                }
                "keep" => {
                    self.advance();
                    let start = self.token().offset;
                    let expr = self.expr()?;
                    let label = self.source[start..self.token().offset].trim().to_owned();
                    self.expect("at")?;
                    self.expect("least")?;
                    let count = self
                        .positive()?
                        .try_into()
                        .map_err(|_| at.error("count too large"))?;
                    Stmt::Keep(expr, label, count)
                }
                "shadow" => {
                    self.advance();
                    let id = self.name()?;
                    self.expect("as")?;
                    Stmt::Shadow(id, self.expr()?)
                }
                _ => return Err(self.expected("a plan statement, return or offer")),
            };
            statements.push(Statement { at, kind });
            self.eat(";");
        };
        self.eat(";");
        self.expect("}")?;
        Ok(Plan {
            at,
            name,
            params,
            statements,
            result,
        })
    }

    fn cost(&mut self) -> Result<u64> {
        if self.eat("cost") {
            self.positive()
        } else {
            Ok(1)
        }
    }

    fn expr(&mut self) -> Result<Expr> {
        self.binary(0, 0)
    }

    fn binary(&mut self, min: u8, depth: usize) -> Result<Expr> {
        if depth > 64 {
            return Err(Error::Limit("expression nesting is too deep".into()));
        }
        let at = self.token().at;
        let kind = match self.peek() {
            "true" | "false" => ExprKind::Literal(Value::Bool(self.advance() == "true")),
            "not" | "!" | "-" => {
                ExprKind::Unary(self.advance().into(), Box::new(self.binary(8, depth + 1)?))
            }
            "if" => {
                self.advance();
                let cond = self.binary(0, depth + 1)?;
                self.expect("then")?;
                let yes = self.binary(0, depth + 1)?;
                self.expect("else")?;
                let no = self.binary(0, depth + 1)?;
                ExprKind::If(Box::new(cond), Box::new(yes), Box::new(no))
            }
            "(" => {
                self.advance();
                let mut args = self.list(")", |p| p.binary(0, depth + 1))?;
                if args.len() == 1 {
                    args.remove(0).kind
                } else {
                    ExprKind::Tuple(args)
                }
            }
            "{" => {
                self.advance();
                ExprKind::Record(self.named_list("}", |p| {
                    p.expect(":")?;
                    p.binary(0, depth + 1)
                })?)
            }
            n if n.starts_with(|c: char| c.is_ascii_digit()) => {
                ExprKind::Literal(Value::Int(self.integer()?))
            }
            s if identifier(s) => {
                let name = self.name()?;
                if self.eat("=>") {
                    ExprKind::Lambda(name, Box::new(self.binary(0, depth + 1)?))
                } else {
                    ExprKind::Name(name)
                }
            }
            _ => return Err(self.expected("an expression")),
        };
        let mut expr = Expr { at, kind };
        let mut chain = depth;
        loop {
            let op = self.peek();
            let kind = if self.eat("(") {
                ExprKind::Call(Box::new(expr), self.list(")", |p| p.binary(0, depth + 1))?)
            } else if self.eat(".") {
                let field = if self.peek().parse::<usize>().is_ok() {
                    self.advance().into()
                } else {
                    self.name()?
                };
                ExprKind::Field(Box::new(expr), field)
            } else {
                let prec = match op {
                    "or" | "||" => 1,
                    "xor" => 2,
                    "and" | "&&" => 3,
                    "==" | "!=" => 4,
                    "<" | "<=" | ">" | ">=" => 5,
                    "+" | "-" => 6,
                    "*" | "/" | "%" => 7,
                    _ => break,
                };
                if prec < min {
                    break;
                }
                self.advance();
                ExprKind::Binary(
                    op.into(),
                    Box::new(expr),
                    Box::new(self.binary(prec + 1, depth + 1)?),
                )
            };
            chain += 1;
            if chain > 128 {
                return Err(Error::Limit("expression is too long".into()));
            }
            expr = Expr { at, kind };
        }
        Ok(expr)
    }
}
