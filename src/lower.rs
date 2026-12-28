use std::collections::{BTreeMap, HashMap};

use crate::eval::{Arena, Id, Op};
use crate::syntax::{Expr, ExprKind, Loc, Outcome, Plan, Program, Stmt};
use crate::value::{Type, domains, product};
use crate::{Budget, Error, Input, Question, Result, Value};

pub enum Observation {
    Ask(Id),
    Invent(usize, Vec<Id>),
}

#[derive(Default)]
pub struct Ir {
    pub arena: Arena,
    pub dimensions: Vec<(Input, Type)>,
    pub filters: Vec<Id>,
    pub checks: Vec<Id>,
    pub choices: Vec<Type>,
    pub constraints: Vec<Id>,
    pub questions: Vec<(Question, Observation)>,
    pub senders: Vec<(String, Type)>,
    pub keeps: Vec<(String, Id, usize)>,
    pub shadows: Vec<(usize, Id)>,
}

type Env = BTreeMap<String, Id>;

pub fn lower(program: &Program, plan: &Plan, budget: &Budget) -> Result<(Ir, Id)> {
    let mut builder = Builder {
        program,
        budget,
        ir: Ir::default(),
        stack: vec![plan.name.clone()],
        calls: 0,
        nesting: 0,
        pure: false,
        sender_ids: HashMap::new(),
    };
    let mut env = Env::new();
    for (name, ty) in &plan.params {
        let id = builder.dimension(plan.at, name.clone(), ty, false)?;
        env.insert(name.clone(), id);
    }
    let result = builder.plan(plan, env, "")?;
    Ok((builder.ir, result))
}

struct Builder<'a> {
    program: &'a Program,
    budget: &'a Budget<'a>,
    ir: Ir,
    stack: Vec<String>,
    calls: usize,
    nesting: usize,
    pure: bool,
    sender_ids: HashMap<Loc, usize>,
}

fn bind(env: &mut Env, at: Loc, name: &str, id: Id) -> Result<()> {
    if env.insert(name.to_owned(), id).is_some() {
        return Err(at.error(format!("duplicate binding '{name}'")));
    }
    Ok(())
}

impl Builder<'_> {
    fn dimension(&mut self, at: Loc, name: String, ty: &Type, draw: bool) -> Result<Id> {
        let index = self.ir.dimensions.len();
        self.ir.dimensions.push((Input { name, draw }, ty.clone()));
        self.ir.arena.push(at, ty.clone(), Op::World(index, draw))
    }

    fn require(&self, id: Id, ty: &Type) -> Result<()> {
        let term = &self.ir.arena[id];
        if !ty.compatible(&term.ty) {
            return Err(term.at.error(format!("expected {ty}, found {}", term.ty)));
        }
        Ok(())
    }

    fn checked(&mut self, at: Loc, id: Id, ty: &Type) -> Result<Id> {
        self.require(id, ty)?;
        if self.ir.arena[id].ty == *ty {
            return Ok(id);
        }
        let check = self.ir.arena.push(at, ty.clone(), Op::Check(id))?;
        self.ir.checks.push(check);
        Ok(check)
    }

    fn world_only(&self, id: Id, context: &str) -> Result<()> {
        let term = &self.ir.arena[id];
        if term.choice {
            return Err(term.at.error(format!(
                "{context} cannot depend on an unresolved offer choice"
            )));
        }
        Ok(())
    }

    fn plan(&mut self, plan: &Plan, mut env: Env, prefix: &str) -> Result<Id> {
        for stmt in &plan.statements {
            self.budget.check()?;
            let at = stmt.at;
            match &stmt.kind {
                Stmt::Dimension(name, ty, draw) => {
                    let id = self.dimension(at, format!("{prefix}{name}"), ty, *draw)?;
                    bind(&mut env, at, name, id)?;
                }
                Stmt::Let(name, expr) => {
                    let id = self.expr(expr, &env)?;
                    self.ir.checks.push(id);
                    bind(&mut env, at, name, id)?;
                }
                Stmt::Where(expr) => {
                    let id = self.expr(expr, &env)?;
                    self.require(id, &Type::Bool)?;
                    self.world_only(id, "where")?;
                    if self.ir.arena[id].draw {
                        return Err(
                            at.error("where can restrict hidden values only, never a private draw")
                        );
                    }
                    self.ir.filters.push(id);
                }
                Stmt::Ask(name, params, expr, cost) => {
                    let limit = self.budget.limits.max_worlds;
                    let domains = domains(params.iter().map(|(_, ty)| ty), limit)?;
                    for args in product(&domains, limit, "public arguments")? {
                        let mut local = env.clone();
                        for ((name, ty), arg) in params.iter().zip(&args) {
                            let id =
                                self.ir
                                    .arena
                                    .push(at, ty.clone(), Op::Literal(arg.clone()))?;
                            local.insert(name.clone(), id);
                        }
                        let id = self.expr(expr, &local)?;
                        self.world_only(id, "ask")?;
                        let question = Question {
                            name: format!("{prefix}{name}"),
                            args,
                            cost: *cost,
                        };
                        self.ir.questions.push((question, Observation::Ask(id)));
                    }
                }
                Stmt::Invent(name, inputs, ty, cost) => {
                    let inputs = self.args(inputs, &env)?;
                    for &id in &inputs {
                        self.world_only(id, "invent")?;
                    }
                    let sender = *self.sender_ids.entry(at).or_insert_with(|| {
                        let index = self.ir.senders.len();
                        let label = if prefix.is_empty() {
                            name.clone()
                        } else {
                            format!("{}.{name}", plan.name)
                        };
                        self.ir.senders.push((label, ty.clone()));
                        index
                    });
                    let question = Question {
                        name: format!("{prefix}{name}"),
                        args: vec![],
                        cost: *cost,
                    };
                    self.ir
                        .questions
                        .push((question, Observation::Invent(sender, inputs)));
                }
                Stmt::Keep(expr, label, min) => {
                    let id = self.expr(expr, &env)?;
                    self.world_only(id, "keep")?;
                    self.ir.keeps.push((label.clone(), id, *min));
                }
                Stmt::Shadow(name, expr) => {
                    let &target = env
                        .get(name)
                        .ok_or_else(|| at.error(format!("unknown hidden value '{name}'")))?;
                    let Op::World(axis, false) = self.ir.arena[target].op else {
                        return Err(at.error("shadow must target a hidden coordinate"));
                    };
                    let ty = self.ir.arena[target].ty.clone();
                    let replacement = if let ExprKind::Lambda(param, body) = &expr.kind {
                        let Type::Table(input, output) = &ty else {
                            return Err(
                                at.error("a pointwise shadow needs a function-valued target")
                            );
                        };
                        let mut entries = Vec::new();
                        for key in input.values(self.budget.limits.max_worlds)? {
                            let mut local = env.clone();
                            let arg =
                                self.ir
                                    .arena
                                    .push(at, *input.clone(), Op::Literal(key.clone()))?;
                            local.insert(param.clone(), arg);
                            let id = self.expr(body, &local)?;
                            self.require(id, output)?;
                            entries.push((key, id));
                        }
                        self.ir.arena.push(at, ty, Op::Table(entries))?
                    } else {
                        let id = self.expr(expr, &env)?;
                        self.require(id, &ty)?;
                        id
                    };
                    self.world_only(replacement, "shadow")?;
                    self.ir.shadows.push((axis, replacement));
                }
            }
        }
        match &plan.result {
            Outcome::Return(expr) => self.expr(expr, &env),
            Outcome::Offer(at, name, ty, predicate) => {
                let index = self.ir.choices.len();
                self.ir.choices.push(ty.clone());
                let choice = self.ir.arena.push(*at, ty.clone(), Op::Choice(index))?;
                bind(&mut env, *at, name, choice)?;
                let constraint = self.expr(predicate, &env)?;
                self.require(constraint, &Type::Bool)?;
                self.ir.constraints.push(constraint);
                Ok(choice)
            }
        }
    }

    fn args(&mut self, args: &[Expr], env: &Env) -> Result<Vec<Id>> {
        args.iter().map(|arg| self.expr(arg, env)).collect()
    }

    fn tuple(&mut self, at: Loc, ids: Vec<Id>) -> Result<Id> {
        let types = ids.iter().map(|&id| self.ir.arena[id].ty.clone()).collect();
        self.ir.arena.push(at, Type::Tuple(types), Op::Tuple(ids))
    }

    fn expr(&mut self, expr: &Expr, env: &Env) -> Result<Id> {
        if self.nesting >= 96 {
            return Err(Error::Limit(
                "expanded expression nesting is too deep".into(),
            ));
        }
        self.nesting += 1;
        let result = self.lower_expr(expr, env);
        self.nesting -= 1;
        result
    }

    fn lower_expr(&mut self, expr: &Expr, env: &Env) -> Result<Id> {
        let at = expr.at;
        let (ty, op) = match &expr.kind {
            ExprKind::Literal(v) => {
                let ty = match v {
                    Value::Int(n) => Type::Int(*n, *n),
                    Value::Bool(_) => Type::Bool,
                    _ => unreachable!(),
                };
                (ty, Op::Literal(v.clone()))
            }
            ExprKind::Name(name) => {
                if let Some(&id) = env.get(name) {
                    return Ok(id);
                }
                let (value, ty) = self
                    .program
                    .constants
                    .get(name)
                    .ok_or_else(|| at.error(format!("unknown value '{name}'")))?;
                (ty.clone(), Op::Literal(value.clone()))
            }
            ExprKind::Tuple(items) => {
                let ids = self.args(items, env)?;
                return self.tuple(at, ids);
            }
            ExprKind::Record(fields) => {
                let values = fields
                    .iter()
                    .map(|(name, expr)| Ok((name.clone(), self.expr(expr, env)?)))
                    .collect::<Result<Vec<_>>>()?;
                let types = values
                    .iter()
                    .map(|(k, v)| (k.clone(), self.ir.arena[*v].ty.clone()))
                    .collect();
                (Type::Record(types), Op::Record(values))
            }
            ExprKind::Field(value, name) => {
                let id = self.expr(value, env)?;
                let ty = match &self.ir.arena[id].ty {
                    Type::Record(fields) => fields.iter().find(|(k, _)| k == name).map(|(_, t)| t),
                    Type::Tuple(fields) => name.parse::<usize>().ok().and_then(|i| fields.get(i)),
                    _ => None,
                }
                .ok_or_else(|| {
                    at.error(format!("{} has no field '{name}'", self.ir.arena[id].ty))
                })?;
                (ty.clone(), Op::Field(id, name.clone()))
            }
            ExprKind::Call(callee, args) => {
                let mut ids = self.args(args, env)?;
                if let ExprKind::Name(name) = &callee.kind
                    && !env.contains_key(name)
                {
                    return self.call(at, name, ids);
                }
                let table = self.expr(callee, env)?;
                let key = if ids.len() == 1 {
                    ids.remove(0)
                } else {
                    self.tuple(at, ids)?
                };
                let Type::Table(input, output) = &self.ir.arena[table].ty else {
                    return Err(at.error("expected a function"));
                };
                self.require(key, input)?;
                (*output.clone(), Op::Lookup(table, key))
            }
            ExprKind::Lambda(..) => {
                return Err(at.error("a lambda is only valid in a function shadow"));
            }
            ExprKind::Unary(op, value) => {
                let id = self.expr(value, env)?;
                let ty = if op == "-" { Type::INTEGER } else { Type::Bool };
                self.require(id, &ty)?;
                (ty, Op::Unary(op.clone(), id))
            }
            ExprKind::Binary(op, lhs, rhs) => {
                let x = self.expr(lhs, env)?;
                let y = self.expr(rhs, env)?;
                let input = match op.as_str() {
                    "==" | "!=" => &self.ir.arena[x].ty,
                    "or" | "||" | "and" | "&&" | "xor" => &Type::Bool,
                    _ => &Type::INTEGER,
                };
                self.require(x, input)?;
                self.require(y, input)?;
                let ty = if matches!(op.as_str(), "+" | "-" | "*" | "/" | "%") {
                    Type::INTEGER
                } else {
                    Type::Bool
                };
                (ty, Op::Binary(op.clone(), x, y))
            }
            ExprKind::If(c, yes, no) => {
                let c = self.expr(c, env)?;
                self.require(c, &Type::Bool)?;
                let x = self.expr(yes, env)?;
                let y = self.expr(no, env)?;
                let mut ty = self.ir.arena[x].ty.clone();
                self.require(y, &ty)?;
                ty.widen(&self.ir.arena[y].ty);
                (ty, Op::If(c, x, y))
            }
        };
        self.ir.arena.push(at, ty, op)
    }

    fn call(&mut self, at: Loc, name: &str, args: Vec<Id>) -> Result<Id> {
        self.budget.check()?;
        if self.stack.iter().any(|s| s == name) {
            return Err(at.error(format!("recursive call to '{name}': calls must be acyclic")));
        }
        self.calls += 1;
        if self.stack.len() > 48 || self.calls > 100_000 {
            return Err(Error::Limit("too many nested or expanded calls".into()));
        }
        let arity = |expected| {
            if args.len() != expected {
                Err(at.error(format!(
                    "'{name}' expects {expected} arguments, got {}",
                    args.len()
                )))
            } else {
                Ok(())
            }
        };
        let mut env = Env::new();
        self.stack.push(name.to_owned());
        let result = if let Some(function) = self.program.functions.get(name) {
            arity(function.params.len())?;
            for ((key, ty), id) in function.params.iter().zip(args) {
                let id = if let Some(ty) = ty {
                    self.checked(at, id, ty)?
                } else {
                    id
                };
                env.insert(key.clone(), id);
            }
            let previous = self.pure;
            self.pure = true;
            let id = self.expr(&function.body, &env)?;
            self.pure = previous;
            if let Some(ty) = &function.result {
                self.checked(at, id, ty)?
            } else {
                id
            }
        } else if let Some(plan) = self.program.plans.iter().find(|p| p.name == name) {
            if self.pure {
                return Err(at.error("a pure function cannot call a plan"));
            }
            arity(plan.params.len())?;
            for ((key, ty), id) in plan.params.iter().zip(args) {
                let id = self.checked(at, id, ty)?;
                env.insert(key.clone(), id);
            }
            self.plan(plan, env, &format!("{name}#{}.", self.calls))?
        } else if matches!(name, "majority" | "count" | "any" | "all") {
            let id = if args.len() == 1 {
                args[0]
            } else {
                self.tuple(at, args)?
            };
            let valid = match &self.ir.arena[id].ty {
                Type::Table(_, out) => **out == Type::Bool,
                Type::Tuple(ts) => !ts.is_empty() && ts.iter().all(|t| *t == Type::Bool),
                _ => false,
            };
            if !valid {
                return Err(at.error(format!(
                    "'{name}' expects a nonempty Boolean tuple or function"
                )));
            }
            let ty = if name == "count" {
                Type::INTEGER
            } else {
                Type::Bool
            };
            self.ir.arena.push(at, ty, Op::Aggregate(name.into(), id))?
        } else {
            return Err(at.error(format!("unknown function or plan '{name}'")));
        };
        self.stack.pop();
        Ok(result)
    }
}
