use std::fmt::{self, Display, Formatter};

use serde::{Deserialize, Serialize};

use crate::model::{Model, Provider};
use crate::search::{split, synthesize};
use crate::value::joined;
use crate::{Budget, Error, Input, Limits, Program, Result, Value};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Certificate {
    pub format: String,
    pub source: String,
    pub plan: String,
    pub cost: u64,
    pub inputs: Vec<Input>,
    pub worlds: Vec<Vec<Value>>,
    pub senders: Vec<SenderTable>,
    pub providers: Vec<Provider>,
    pub nodes: Vec<Node>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SenderTable {
    pub name: String,
    pub rows: Vec<TableRow>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TableRow {
    pub inputs: Vec<Value>,
    pub reply: Value,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Node {
    pub worlds: Vec<usize>,
    pub action: Action,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Action {
    Return(Value),
    Ask {
        provider: usize,
        branches: Vec<Branch>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Branch {
    pub reply: Value,
    pub next: usize,
}

impl Certificate {
    pub const FORMAT: &str = "unask-1";

    pub fn verify(self, source: Option<&str>, optimal: bool, limits: &Limits) -> Result<Program> {
        if self.format != Self::FORMAT {
            return Err(Error::Certificate(format!(
                "unsupported format '{}'",
                self.format
            )));
        }
        if source.is_some_and(|s| s != self.source) {
            return Err(Error::Certificate("source does not match".into()));
        }
        let budget = Budget::new(limits);
        let mut model = Model::build(&self.source, Some(&self.plan), &budget)?;
        if self.inputs != model.inputs || self.worlds != model.worlds {
            return Err(Error::Certificate(
                "initial worlds do not match the source".into(),
            ));
        }
        if self.senders.len() != model.senders.len() {
            return Err(Error::Certificate("wrong number of sender tables".into()));
        }
        let mut assignment = Vec::new();
        for (table, sender) in self.senders.iter().zip(&model.senders) {
            if table.name != sender.name || table.rows.len() != sender.inputs.len() {
                return Err(Error::Certificate(format!(
                    "invalid table for {}",
                    sender.name
                )));
            }
            let mut replies = Vec::new();
            for (row, inputs) in table.rows.iter().zip(&sender.inputs) {
                if row.inputs != *inputs || !sender.outputs.contains(&row.reply) {
                    return Err(Error::Certificate(format!(
                        "invalid row for {}",
                        sender.name
                    )));
                }
                replies.push(row.reply.clone());
            }
            assignment.push(replies);
        }
        model.set_tables(&assignment);
        if self.providers != model.providers {
            return Err(Error::Certificate(
                "questions or replies do not match the providers".into(),
            ));
        }
        self.replay(&model, &budget)?;
        if optimal {
            let (best, _) = synthesize(model, &self.source, &budget)?;
            if best.cost != self.cost {
                return Err(Error::Certificate(format!(
                    "cost {} is not optimal, expected {}",
                    self.cost, best.cost
                )));
            }
        }
        Ok(Program { certificate: self })
    }

    fn replay(&self, model: &Model, budget: &Budget) -> Result<()> {
        let mut seen = vec![false; self.nodes.len()];
        let mut pending = vec![(0, (0..self.worlds.len()).collect::<Vec<_>>(), 0u64)];
        let mut worst = 0;
        while let Some((id, worlds, cost)) = pending.pop() {
            budget.check()?;
            let invalid = |why: &str| Error::Certificate(format!("node {id}: {why}"));
            let node = self.nodes.get(id).ok_or_else(|| invalid("missing node"))?;
            if seen[id] {
                return Err(invalid("cycle or repeated node"));
            }
            seen[id] = true;
            if node.worlds != worlds {
                return Err(invalid("wrong surviving worlds"));
            }
            if let Some(reason) = model.violation(&worlds) {
                return Err(invalid(&reason));
            }
            match &node.action {
                Action::Return(answer) => {
                    if !worlds.iter().all(|&i| model.answers[i].contains(answer)) {
                        return Err(invalid("result is not acceptable in every surviving world"));
                    }
                    worst = worst.max(cost);
                }
                Action::Ask { provider, branches } => {
                    let provider = self
                        .providers
                        .get(*provider)
                        .ok_or_else(|| invalid("unknown question"))?;
                    let mut groups = split(provider, &worlds);
                    if groups.len() < 2 || groups.len() != branches.len() {
                        return Err(invalid("wrong number of reply branches"));
                    }
                    let cost = cost
                        .checked_add(provider.question.cost)
                        .ok_or_else(|| invalid("cost overflow"))?;
                    for branch in branches {
                        let group = groups
                            .remove(&branch.reply)
                            .ok_or_else(|| invalid("unexpected or repeated reply"))?;
                        pending.push((branch.next, group, cost));
                    }
                }
            }
        }
        if seen.contains(&false) {
            return Err(Error::Certificate("unreachable node".into()));
        }
        if self.cost != worst {
            return Err(Error::Certificate(format!("wrong cost, expected {worst}")));
        }
        Ok(())
    }
}

impl Display for Program {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        let cert = &self.certificate;
        writeln!(
            f,
            "plan {}  ({} worlds, worst-case cost {})",
            cert.plan,
            cert.worlds.len(),
            cert.cost
        )?;
        for sender in &cert.senders {
            writeln!(f, "  invent {}", sender.name)?;
            for row in &sender.rows {
                writeln!(f, "    ({}) -> {}", joined(&row.inputs), row.reply)?;
            }
        }
        let mut pending = vec![(0, 1, None)];
        while let Some((id, depth, reply)) = pending.pop() {
            let node = &cert.nodes[id];
            write!(f, "{}", "  ".repeat(depth))?;
            if let Some(reply) = reply {
                write!(f, "{reply} -> ")?;
            }
            match &node.action {
                Action::Return(value) => write!(f, "return {value}")?,
                Action::Ask { provider, branches } => {
                    let question = &cert.providers[*provider].question;
                    write!(f, "ask {question} (cost {})", question.cost)?;
                    for branch in branches.iter().rev() {
                        pending.push((branch.next, depth + 1, Some(&branch.reply)));
                    }
                }
            }
            writeln!(f, "  [worlds: {}]", joined(&node.worlds))?;
        }
        Ok(())
    }
}
