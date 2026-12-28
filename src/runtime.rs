use std::collections::BTreeMap;

use serde::Serialize;

use crate::{Action, Certificate, Error, Program, Question, Result, Value};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Exchange {
    pub question: Question,
    pub reply: Value,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Transcript {
    pub exchanges: Vec<Exchange>,
    pub result: Value,
    pub cost: u64,
}

pub struct Session<'a> {
    certificate: &'a Certificate,
    node: usize,
    exchanges: Vec<Exchange>,
}

impl Program {
    pub fn send(&self, sender: &str, inputs: &[Value]) -> Result<&Value> {
        let table = self
            .certificate
            .senders
            .iter()
            .find(|table| table.name == sender)
            .ok_or_else(|| Error::Input(format!("unknown sender '{sender}'")))?;
        let expected = table.rows[0].inputs.len();
        if inputs.len() != expected {
            return Err(Error::Input(format!(
                "'{sender}' expects {expected} inputs, got {}",
                inputs.len()
            )));
        }
        table
            .rows
            .iter()
            .find(|row| {
                row.inputs
                    .iter()
                    .zip(inputs)
                    .all(|(v, input)| v.matches(input))
            })
            .map(|row| &row.reply)
            .ok_or_else(|| {
                Error::Input(format!(
                    "inputs do not match any admissible row of '{sender}'"
                ))
            })
    }

    pub fn session(&self) -> Session<'_> {
        Session {
            certificate: &self.certificate,
            node: 0,
            exchanges: Vec::new(),
        }
    }

    pub fn run(&self, inputs: &BTreeMap<String, Value>) -> Result<Transcript> {
        let cert = &self.certificate;
        for name in inputs.keys() {
            if !cert.inputs.iter().any(|i| i.name == *name) {
                return Err(Error::Input(format!("unknown input '{name}'")));
            }
        }
        for input in &cert.inputs {
            if !input.draw && !inputs.contains_key(&input.name) {
                return Err(Error::Input(format!(
                    "missing hidden input '{}'",
                    input.name
                )));
            }
        }
        let candidates: Vec<_> = cert
            .worlds
            .iter()
            .enumerate()
            .filter_map(|(index, world)| {
                cert.inputs
                    .iter()
                    .zip(world)
                    .all(|(input, value)| inputs.get(&input.name).is_none_or(|v| value.matches(v)))
                    .then_some(index)
            })
            .collect();
        let world = match candidates.as_slice() {
            [] => {
                return Err(Error::Input(
                    "inputs do not describe an admissible world".into(),
                ));
            }
            [only] => *only,
            _ => candidates[rand::random_range(0..candidates.len())],
        };
        let mut session = self.session();
        while let Action::Ask { provider, .. } = cert.nodes[session.node].action {
            session.reply(&cert.providers[provider].replies[world])?;
        }
        session.finish()
    }
}

impl<'a> Session<'a> {
    pub fn question(&self) -> Option<&'a Question> {
        match self.certificate.nodes[self.node].action {
            Action::Return(_) => None,
            Action::Ask { provider, .. } => Some(&self.certificate.providers[provider].question),
        }
    }

    pub fn reply(&mut self, value: &Value) -> Result<()> {
        let Action::Ask { provider, branches } = &self.certificate.nodes[self.node].action else {
            return Err(Error::Input("the plan has already returned".into()));
        };
        let branch = branches
            .iter()
            .find(|branch| branch.reply.matches(value))
            .ok_or_else(|| Error::Input("reply is inconsistent with the conversation".into()))?;
        self.exchanges.push(Exchange {
            question: self.certificate.providers[*provider].question.clone(),
            reply: branch.reply.clone(),
        });
        self.node = branch.next;
        Ok(())
    }

    pub fn finish(self) -> Result<Transcript> {
        let Action::Return(result) = &self.certificate.nodes[self.node].action else {
            return Err(Error::Input("the plan is still waiting for a reply".into()));
        };
        Ok(Transcript {
            cost: self.exchanges.iter().map(|e| e.question.cost).sum(),
            exchanges: self.exchanges,
            result: result.clone(),
        })
    }
}
