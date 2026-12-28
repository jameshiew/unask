use std::collections::{HashMap, HashSet};
use std::fmt::{self, Display, Formatter};

use serde::{Deserialize, Serialize};

use crate::eval::{Evaluator, Id};
use crate::lower::{self, Ir, Observation};
use crate::syntax;
use crate::value::{domains, joined, product};
use crate::{Budget, Error, Result, Value};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Input {
    pub name: String,
    pub draw: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Question {
    pub name: String,
    pub args: Vec<Value>,
    pub cost: u64,
}

impl Display for Question {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.write_str(&self.name)?;
        if !self.args.is_empty() {
            write!(f, "({})", joined(&self.args))?;
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Provider {
    pub question: Question,
    pub replies: Vec<Value>,
}

pub struct Keep {
    pub label: String,
    pub minimum: usize,
    pub values: Vec<Value>,
}

pub struct Shadow {
    pub axis: usize,
    pub partners: Vec<usize>,
}

pub struct Sender {
    pub name: String,
    pub inputs: Vec<Vec<Value>>,
    pub outputs: Vec<Value>,
}

pub struct Model {
    pub plan: String,
    pub inputs: Vec<Input>,
    pub worlds: Vec<Vec<Value>>,
    pub answers: Vec<Vec<Value>>,
    pub keeps: Vec<Keep>,
    pub shadows: Vec<Shadow>,
    pub providers: Vec<Provider>,
    pub senders: Vec<Sender>,
    pub channels: Vec<Channel>,
}

pub struct Channel {
    pub question: usize,
    pub sender: usize,
    pub rows: Vec<usize>,
}

impl Model {
    pub fn build(source: &str, entry: Option<&str>, budget: &Budget) -> Result<Self> {
        budget.check()?;
        let program = syntax::parse(source)?;
        let plan = match entry {
            Some(name) => program
                .plans
                .iter()
                .find(|p| p.name == name)
                .ok_or_else(|| Error::Model(format!("unknown plan '{name}'")))?,
            None => program
                .plans
                .iter()
                .find(|p| p.name == "main")
                .or_else(|| program.plans.last())
                .ok_or_else(|| Error::Model("expected at least one plan".into()))?,
        };
        let (ir, result) = lower::lower(&program, plan, budget)?;
        let limit = budget.limits.max_worlds;
        let mut model = Self {
            plan: plan.name.clone(),
            inputs: ir
                .dimensions
                .iter()
                .map(|(input, _)| input.clone())
                .collect(),
            worlds: Vec::new(),
            answers: Vec::new(),
            keeps: ir
                .keeps
                .iter()
                .map(|(label, _, minimum)| Keep {
                    label: label.clone(),
                    minimum: *minimum,
                    values: Vec::new(),
                })
                .collect(),
            shadows: Vec::new(),
            providers: ir
                .questions
                .iter()
                .map(|(question, _)| Provider {
                    question: question.clone(),
                    replies: Vec::new(),
                })
                .collect(),
            senders: ir
                .senders
                .iter()
                .map(|(name, ty)| {
                    Ok(Sender {
                        name: name.clone(),
                        inputs: Vec::new(),
                        outputs: ty.values(limit)?,
                    })
                })
                .collect::<Result<_>>()?,
            channels: ir
                .questions
                .iter()
                .enumerate()
                .filter_map(|(question, (_, obs))| match obs {
                    Observation::Invent(sender, _) => Some(Channel {
                        question,
                        sender: *sender,
                        rows: Vec::new(),
                    }),
                    _ => None,
                })
                .collect(),
        };
        model.enumerate(&ir, result, budget)?;
        Ok(model)
    }

    fn enumerate(&mut self, ir: &Ir, result: Id, budget: &Budget) -> Result<()> {
        let limit = budget.limits.max_worlds;
        let axes = domains(ir.dimensions.iter().map(|(_, t)| t), limit)?;
        let choices = domains(ir.choices.iter(), limit)?;
        let mut replacements = vec![Vec::new(); ir.shadows.len()];
        let mut indices = vec![HashMap::new(); ir.senders.len()];
        let worlds = product(&axes, limit, "world count")?;
        let assignments = product(&choices, limit, "joint offer choices")?;
        let work_per_world =
            assignments.len() + ir.questions.len() + ir.keeps.len() + ir.shadows.len();
        let max_worlds = 8_000_000 / work_per_world;
        if ir.filters.is_empty() && worlds.len() > max_worlds {
            return Err(Error::Limit("the finite model is too large".into()));
        }
        for world in worlds {
            budget.check()?;
            let mut eval = ir.arena.evaluator(&world);
            if !satisfies(&mut eval, &ir.filters)? {
                continue;
            }
            if self.worlds.len() >= max_worlds {
                return Err(Error::Limit("the finite model is too large".into()));
            }
            let mut seen = HashSet::new();
            let mut answers = Vec::new();
            for assignment in assignments.clone() {
                budget.check()?;
                eval.set_choices(assignment);
                if !satisfies(&mut eval, &ir.constraints)? {
                    continue;
                }
                for &id in &ir.checks {
                    eval.get(id)?;
                }
                let answer = eval.get(result)?;
                if seen.insert(answer.clone()) {
                    answers.push(answer);
                }
            }
            self.answers.push(answers);
            for (keep, (_, id, _)) in self.keeps.iter_mut().zip(&ir.keeps) {
                keep.values.push(eval.get(*id)?);
            }
            for (values, (_, id)) in replacements.iter_mut().zip(&ir.shadows) {
                values.push(eval.get(*id)?);
            }
            let mut channels = self.channels.iter_mut();
            for (provider, (_, observation)) in self.providers.iter_mut().zip(&ir.questions) {
                match observation {
                    Observation::Ask(id) => provider.replies.push(eval.get(*id)?),
                    Observation::Invent(sender, args) => {
                        let args = args
                            .iter()
                            .map(|&id| eval.get(id))
                            .collect::<Result<Vec<_>>>()?;
                        let row = indices[*sender].entry(args.clone()).or_insert_with(|| {
                            let rows = &mut self.senders[*sender].inputs;
                            rows.push(args);
                            rows.len() - 1
                        });
                        channels.next().unwrap().rows.push(*row);
                    }
                }
            }
            self.worlds.push(world);
        }
        if self.worlds.is_empty() {
            return Err(Error::Model(
                "where clauses leave no admissible worlds".into(),
            ));
        }
        if ir.shadows.is_empty() {
            return Ok(());
        }
        let ids: HashMap<_, _> = self
            .worlds
            .iter()
            .enumerate()
            .map(|(i, w)| (w, i))
            .collect();
        for (&(axis, id), values) in ir.shadows.iter().zip(replacements) {
            let name = &self.inputs[axis].name;
            let at = ir.arena[id].at;
            let mut partners = Vec::new();
            for (i, value) in values.into_iter().enumerate() {
                let mut partner = self.worlds[i].clone();
                partner[axis] = value;
                partners.push(*ids.get(&partner).ok_or_else(|| {
                    at.error(format!(
                        "shadow of {name} does not preserve the admissible worlds: {} maps to {}",
                        self.world(i),
                        partner[axis]
                    ))
                })?);
            }
            for (i, &j) in partners.iter().enumerate() {
                if partners[j] != i {
                    return Err(at.error(format!(
                        "shadow of {name} is not an involution: {} maps twice to {}",
                        self.worlds[i][axis], self.worlds[partners[j]][axis]
                    )));
                }
            }
            self.shadows.push(Shadow { axis, partners });
        }
        Ok(())
    }

    pub fn world(&self, id: usize) -> String {
        let parts = self
            .inputs
            .iter()
            .zip(&self.worlds[id])
            .map(|(input, value)| format!("{} = {value}", input.name))
            .collect::<Vec<_>>();
        format!("{{{}}}", joined(&parts))
    }

    pub fn set_tables(&mut self, tables: &[Vec<Value>]) {
        for channel in &self.channels {
            let replies = &mut self.providers[channel.question].replies;
            replies.clear();
            replies.extend(
                channel
                    .rows
                    .iter()
                    .map(|&row| tables[channel.sender][row].clone()),
            );
        }
    }
}

fn satisfies(eval: &mut Evaluator, predicates: &[Id]) -> Result<bool> {
    for &id in predicates {
        if !eval.test(id)? {
            return Ok(false);
        }
    }
    Ok(true)
}
