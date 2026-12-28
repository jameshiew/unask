use std::collections::BTreeMap;

use crate::syntax::Loc;
use crate::value::Type;
use crate::{Error, Result, Value};

pub type Id = usize;

pub struct Term {
    pub at: Loc,
    pub ty: Type,
    pub choice: bool,
    pub draw: bool,
    depth: usize,
    pub op: Op,
}

pub enum Op {
    Literal(Value),
    World(usize, bool),
    Choice(usize),
    Tuple(Vec<Id>),
    Record(Vec<(String, Id)>),
    Table(Vec<(Value, Id)>),
    Field(Id, String),
    Lookup(Id, Id),
    Unary(String, Id),
    Binary(String, Id, Id),
    If(Id, Id, Id),
    Aggregate(String, Id),
    Check(Id),
}

impl Op {
    fn visit(&self, mut visit: impl FnMut(Id)) {
        match self {
            Self::World(..) | Self::Choice(_) | Self::Literal(_) => {}
            Self::Field(x, _) | Self::Unary(_, x) | Self::Aggregate(_, x) | Self::Check(x) => {
                visit(*x)
            }
            Self::Tuple(ids) => ids.iter().copied().for_each(visit),
            Self::Record(fields) => fields.iter().for_each(|(_, x)| visit(*x)),
            Self::Table(rows) => rows.iter().for_each(|(_, x)| visit(*x)),
            Self::Lookup(x, y) | Self::Binary(_, x, y) => {
                visit(*x);
                visit(*y);
            }
            Self::If(c, x, y) => {
                visit(*c);
                visit(*x);
                visit(*y);
            }
        }
    }
}

#[derive(Default)]
pub struct Arena(Vec<Term>);

impl std::ops::Index<Id> for Arena {
    type Output = Term;

    fn index(&self, id: Id) -> &Term {
        &self.0[id]
    }
}

impl Arena {
    pub fn push(&mut self, at: Loc, ty: Type, op: Op) -> Result<Id> {
        ty.check_size()?;
        let mut choice = matches!(op, Op::Choice(_));
        let mut draw = matches!(op, Op::World(_, true));
        let mut depth = 1;
        op.visit(|id| {
            choice |= self[id].choice;
            draw |= self[id].draw;
            depth = depth.max(self[id].depth + 1);
        });
        if depth > 128 || self.0.len() >= 250_000 {
            return Err(Error::Limit("expanded expression is too large".into()));
        }
        let id = self.0.len();
        self.0.push(Term {
            at,
            ty,
            choice,
            draw,
            depth,
            op,
        });
        Ok(id)
    }

    pub fn evaluator<'a>(&'a self, world: &'a [Value]) -> Evaluator<'a> {
        Evaluator {
            arena: self,
            world,
            choices: Vec::new(),
            cache: vec![None; self.0.len()],
            dependent: Vec::new(),
        }
    }
}

pub struct Evaluator<'a> {
    arena: &'a Arena,
    world: &'a [Value],
    choices: Vec<Value>,
    cache: Vec<Option<Value>>,
    dependent: Vec<Id>,
}

impl Evaluator<'_> {
    pub fn set_choices(&mut self, choices: Vec<Value>) {
        for id in self.dependent.drain(..) {
            self.cache[id] = None;
        }
        self.choices = choices;
    }

    pub fn test(&mut self, id: Id) -> Result<bool> {
        match self.get(id)? {
            Value::Bool(b) => Ok(b),
            _ => Err(self.arena[id].at.error("expected Bool")),
        }
    }

    pub fn get(&mut self, id: Id) -> Result<Value> {
        if let Some(value) = &self.cache[id] {
            return Ok(value.clone());
        }
        let term = &self.arena[id];
        let at = term.at;
        let result = match &term.op {
            Op::Literal(v) => v.clone(),
            Op::World(index, _) => self.world[*index].clone(),
            Op::Choice(index) => self
                .choices
                .get(*index)
                .ok_or_else(|| at.error("unresolved offer choice"))?
                .clone(),
            Op::Tuple(ids) => {
                Value::Tuple(ids.iter().map(|&id| self.get(id)).collect::<Result<_>>()?)
            }
            Op::Record(fields) => Value::Record(
                fields
                    .iter()
                    .map(|(name, id)| Ok((name.clone(), self.get(*id)?)))
                    .collect::<Result<BTreeMap<_, _>>>()?,
            ),
            Op::Table(rows) => Value::Table {
                entries: rows
                    .iter()
                    .map(|(k, id)| Ok((k.clone(), self.get(*id)?)))
                    .collect::<Result<_>>()?,
            },
            Op::Field(v, field) => match self.get(*v)? {
                Value::Record(mut fields) => fields.remove(field).unwrap(),
                Value::Tuple(mut values) => values.swap_remove(field.parse().unwrap()),
                _ => unreachable!(),
            },
            Op::Lookup(table, key) => {
                let key = self.get(*key)?;
                let Value::Table { entries } = self.get(*table)? else {
                    unreachable!()
                };
                entries
                    .into_iter()
                    .find(|(k, _)| k == &key)
                    .map(|(_, v)| v)
                    .ok_or_else(|| at.error(format!("function is undefined at {key}")))?
            }
            Op::If(cond, yes, no) => {
                let branch = if self.test(*cond)? { yes } else { no };
                self.get(*branch)?
            }
            Op::Unary(op, value) => match (op.as_str(), self.get(*value)?) {
                ("-", Value::Int(n)) => Value::Int(
                    n.checked_neg()
                        .ok_or_else(|| at.error("integer overflow"))?,
                ),
                ("not" | "!", Value::Bool(v)) => Value::Bool(!v),
                _ => unreachable!(),
            },
            Op::Binary(op, x, y) => match op.as_str() {
                "and" | "&&" => Value::Bool(self.test(*x)? && self.test(*y)?),
                "or" | "||" => Value::Bool(self.test(*x)? || self.test(*y)?),
                "xor" => Value::Bool(self.test(*x)? ^ self.test(*y)?),
                _ => binary(at, op, self.get(*x)?, self.get(*y)?)?,
            },
            Op::Aggregate(op, arg) => {
                let values = match self.get(*arg)? {
                    Value::Table { entries } => entries.into_iter().map(|(_, v)| v).collect(),
                    Value::Tuple(values) => values,
                    _ => unreachable!(),
                };
                let yes = values.iter().filter(|v| **v == Value::Bool(true)).count();
                match op.as_str() {
                    "majority" => Value::Bool(yes > values.len() / 2),
                    "all" => Value::Bool(yes == values.len()),
                    "any" => Value::Bool(yes > 0),
                    "count" => Value::Int(yes as i64),
                    _ => unreachable!(),
                }
            }
            Op::Check(inner) => {
                let value = self.get(*inner)?;
                if !term.ty.contains(&value) {
                    return Err(at.error(format!("{value} is outside {}", term.ty)));
                }
                value
            }
        };
        if term.choice {
            self.dependent.push(id);
        }
        self.cache[id] = Some(result.clone());
        Ok(result)
    }
}

fn binary(at: Loc, op: &str, x: Value, y: Value) -> Result<Value> {
    let b = match op {
        "==" => x == y,
        "!=" => x != y,
        "<" => x < y,
        "<=" => x <= y,
        ">" => x > y,
        ">=" => x >= y,
        _ => {
            let (Value::Int(x), Value::Int(y)) = (x, y) else {
                unreachable!()
            };
            let n = match op {
                "+" => x.checked_add(y),
                "-" => x.checked_sub(y),
                "*" => x.checked_mul(y),
                "/" | "%" if y == 0 => return Err(at.error("division by zero")),
                "/" => x.checked_div(y),
                "%" => x.checked_rem(y),
                _ => unreachable!(),
            };
            return n
                .map(Value::Int)
                .ok_or_else(|| at.error("integer overflow"));
        }
    };
    Ok(Value::Bool(b))
}
