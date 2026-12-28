use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write;

use crate::certificate::{Action, Branch, Certificate, Node, SenderTable, TableRow};
use crate::model::{Model, Provider};
use crate::value::{checked_size, joined};
use crate::{Budget, Error, Result, Value};

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Stats {
    pub worlds: usize,
    pub tables: usize,
    pub feasible_tables: usize,
    pub states: usize,
}

pub fn split(provider: &Provider, worlds: &[usize]) -> BTreeMap<Value, Vec<usize>> {
    let mut groups = BTreeMap::new();
    for &world in worlds {
        groups
            .entry(provider.replies[world].clone())
            .or_insert_with(Vec::new)
            .push(world);
    }
    groups
}

impl Model {
    fn common_answer(&self, worlds: &[usize], budget: &Budget) -> Result<Option<&Value>> {
        let first = &self.answers[worlds[0]];
        if first.len() < 16 {
            return Ok(first.iter().find(|answer| {
                worlds[1..]
                    .iter()
                    .all(|&i| self.answers[i].contains(answer))
            }));
        }
        let mut candidates: Vec<_> = first.iter().collect();
        for &i in &worlds[1..] {
            budget.check()?;
            let answers: HashSet<_> = self.answers[i].iter().collect();
            candidates.retain(|answer| answers.contains(answer));
            if candidates.is_empty() {
                break;
            }
        }
        Ok(candidates.first().copied())
    }

    pub fn violation(&self, worlds: &[usize]) -> Option<String> {
        for keep in &self.keeps {
            let mut distinct = HashSet::new();
            for &i in worlds {
                distinct.insert(&keep.values[i]);
                if distinct.len() >= keep.minimum {
                    break;
                }
            }
            if distinct.len() < keep.minimum {
                let remain = if distinct.len() == 1 {
                    "1 distinct value remains".to_owned()
                } else {
                    format!("{} distinct values remain", distinct.len())
                };
                return Some(format!(
                    "Cannot keep {} at least {}. Only {remain}.",
                    keep.label, keep.minimum
                ));
            }
        }
        for shadow in &self.shadows {
            for &i in worlds {
                let partner = shadow.partners[i];
                if worlds.binary_search(&partner).is_err() {
                    return Some(format!(
                        "Cannot preserve shadow of {}. {} has lost its partner {}.",
                        self.inputs[shadow.axis].name,
                        self.world(i),
                        self.world(partner)
                    ));
                }
            }
        }
        None
    }

    fn result_conflict(&self, budget: &Budget) -> Result<Option<String>> {
        if let Some(i) = self.answers.iter().position(Vec::is_empty) {
            return Ok(Some(format!(
                "no acceptable result in world {}",
                self.world(i)
            )));
        }
        for shadow in &self.shadows {
            for (i, &j) in shadow.partners.iter().enumerate() {
                if i < j && self.common_answer(&[i, j], budget)?.is_none() {
                    return Ok(Some(format!(
                        "Cannot preserve shadow of {}.\nWorld A  {}  requires {}\nWorld B  {}  requires {}\nThese worlds must remain indistinguishable, but have no common result.",
                        self.inputs[shadow.axis].name,
                        self.world(i),
                        joined(&self.answers[i]),
                        self.world(j),
                        joined(&self.answers[j])
                    )));
                }
            }
        }
        if self.answers.iter().all(|answers| answers.len() == 1) {
            let mut groups = BTreeMap::new();
            for (i, answers) in self.answers.iter().enumerate() {
                groups.entry(&answers[0]).or_insert_with(Vec::new).push(i);
            }
            for (answer, worlds) in groups {
                if let Some(reason) = self.violation(&worlds) {
                    return Ok(Some(format!(
                        "A result of {answer} alone breaks a promise. {reason}"
                    )));
                }
            }
        }
        Ok(None)
    }
}

enum Move {
    Return(Value),
    Ask(usize),
}

struct Solution {
    cost: u128,
    first: Move,
}

struct Search<'a> {
    model: &'a Model,
    budget: &'a Budget<'a>,
    memo: HashMap<Vec<usize>, Option<Solution>>,
    states: &'a mut usize,
}

impl Search<'_> {
    fn solve(&mut self, worlds: &[usize], depth: usize) -> Result<Option<u128>> {
        self.budget.check()?;
        if let Some(cached) = self.memo.get(worlds) {
            return Ok(cached.as_ref().map(|s| s.cost));
        }
        if *self.states >= self.budget.limits.max_states {
            return Err(Error::Limit(format!(
                "search exceeded {} states",
                self.budget.limits.max_states
            )));
        }
        if depth > 256 {
            return Err(Error::Limit("decision tree depth exceeds 256".into()));
        }
        *self.states += 1;
        let best = if self.model.violation(worlds).is_some() {
            None
        } else if let Some(answer) = self.model.common_answer(worlds, self.budget)? {
            Some(Solution {
                cost: 0,
                first: Move::Return(answer.clone()),
            })
        } else {
            self.best_question(worlds, depth)?
        };
        let cost = best.as_ref().map(|s| s.cost);
        self.memo.insert(worlds.to_vec(), best);
        Ok(cost)
    }

    fn best_question(&mut self, worlds: &[usize], depth: usize) -> Result<Option<Solution>> {
        let mut best: Option<Solution> = None;
        'question: for (id, provider) in self.model.providers.iter().enumerate() {
            self.budget.check()?;
            let price = u128::from(provider.question.cost);
            if best.as_ref().is_some_and(|s| price >= s.cost) {
                continue;
            }
            let groups = split(provider, worlds);
            if groups.len() < 2 {
                continue;
            }
            let mut cost = price;
            for group in groups.values() {
                let Some(child) = self.solve(group, depth + 1)? else {
                    continue 'question;
                };
                cost = cost.max(price + child);
                if best.as_ref().is_some_and(|s| cost >= s.cost) {
                    continue 'question;
                }
            }
            best = Some(Solution {
                cost,
                first: Move::Ask(id),
            });
        }
        Ok(best)
    }

    fn tree(&self, worlds: Vec<usize>, nodes: &mut Vec<Node>) -> usize {
        let step = self.memo[&worlds].as_ref().unwrap();
        let id = nodes.len();
        let action = match &step.first {
            Move::Return(answer) => Action::Return(answer.clone()),
            Move::Ask(provider) => Action::Ask {
                provider: *provider,
                branches: Vec::new(),
            },
        };
        nodes.push(Node { worlds, action });
        if let Move::Ask(provider) = step.first {
            let groups = split(&self.model.providers[provider], &nodes[id].worlds);
            let branches = groups
                .into_iter()
                .map(|(reply, group)| Branch {
                    reply,
                    next: self.tree(group, nodes),
                })
                .collect();
            nodes[id].action = Action::Ask { provider, branches };
        }
        id
    }

    fn explain(&self, worlds: &[usize], depth: usize, out: &mut String) {
        if out.len() > 16_384 {
            return;
        }
        let pad = "  ".repeat(depth);
        if let Some(why) = self.model.violation(worlds) {
            let _ = writeln!(out, "{pad}{why}");
            return;
        }
        let mut useful = false;
        for provider in &self.model.providers {
            let groups = split(provider, worlds);
            if groups.len() < 2 {
                continue;
            }
            useful = true;
            if let Some((reply, child)) = groups
                .iter()
                .find(|(_, group)| matches!(self.memo.get(group.as_slice()), Some(None)))
            {
                let _ = writeln!(out, "{pad}{} can reply {reply}:", provider.question);
                self.explain(child, depth + 1, out);
            }
            if out.len() > 16_384 {
                break;
            }
        }
        if !useful {
            let _ = writeln!(
                out,
                "{pad}No question separates these {} worlds and no result works in all of them.",
                worlds.len()
            );
        }
    }
}

fn assignment(model: &Model, index: usize, mut stride: usize) -> Option<(Vec<Vec<Value>>, usize)> {
    // Relabeling one sender's replies preserves every split, cost and promise.
    let mut tables = Vec::with_capacity(model.senders.len());
    let mut multiplicity = 1;
    for sender in &model.senders {
        let alphabet = sender.outputs.len();
        let mut used = 0;
        let mut replies = Vec::with_capacity(sender.inputs.len());
        for _ in &sender.inputs {
            stride /= alphabet;
            let label = index / stride % alphabet;
            if label > used {
                return None;
            }
            if label == used {
                multiplicity *= alphabet - used;
                used += 1;
            }
            replies.push(sender.outputs[label].clone());
        }
        tables.push(replies);
    }
    Some((tables, multiplicity))
}

pub fn synthesize(mut model: Model, source: &str, budget: &Budget) -> Result<(Certificate, Stats)> {
    let root: Vec<_> = (0..model.worlds.len()).collect();
    let conflict = match model.violation(&root) {
        Some(reason) => Some(reason),
        None => model.result_conflict(budget)?,
    };
    budget.check()?;
    if let Some(reason) = conflict {
        return Err(Error::Impossible { reason });
    }
    let tables = checked_size(
        model
            .senders
            .iter()
            .flat_map(|s| std::iter::repeat_n(s.outputs.len(), s.inputs.len())),
        budget.limits.max_tables,
        "sender table combinations",
    )?;
    let mut stats = Stats {
        worlds: root.len(),
        tables,
        ..Stats::default()
    };
    let mut best = None;
    let mut failures = BTreeMap::new();
    for index in 0..tables {
        budget.check()?;
        let Some((assignment, multiplicity)) = assignment(&model, index, tables) else {
            continue;
        };
        model.set_tables(&assignment);
        let mut search = Search {
            model: &model,
            budget,
            memo: HashMap::new(),
            states: &mut stats.states,
        };
        if let Some(cost) = search.solve(&root, 0)? {
            stats.feasible_tables += multiplicity;
            if best.as_ref().is_none_or(|(price, _, _)| cost < *price) {
                let mut nodes = Vec::new();
                search.tree(root.clone(), &mut nodes);
                best = Some((cost, nodes, assignment));
            }
            if cost == 0 {
                stats.feasible_tables = tables;
                break;
            }
        } else if best.is_none() && failures.len() < 64 {
            let mut reason = String::new();
            search.explain(&root, 0, &mut reason);
            *failures.entry(reason).or_insert(0usize) += multiplicity;
        }
    }
    budget.check()?;
    let Some((cost, nodes, assignment)) = best else {
        let mut reason = String::new();
        if !model.senders.is_empty() {
            let _ = writeln!(
                reason,
                "0 of {tables} sender tables work. Failures grouped up to reply renaming:"
            );
        }
        let mut reported = 0;
        for (why, count) in failures {
            if !model.senders.is_empty() {
                let noun = if count == 1 { "table" } else { "tables" };
                let _ = writeln!(reason, "{count} {noun}:");
            }
            reason.push_str(&why);
            reported += count;
        }
        if reported < tables {
            let _ = writeln!(
                reason,
                "{} other failing tables omitted.",
                tables - reported
            );
        }
        return Err(Error::Impossible {
            reason: reason.trim_end().to_owned(),
        });
    };
    model.set_tables(&assignment);
    let senders = model
        .senders
        .into_iter()
        .zip(assignment)
        .map(|(sender, replies)| SenderTable {
            name: sender.name,
            rows: sender
                .inputs
                .into_iter()
                .zip(replies)
                .map(|(inputs, reply)| TableRow { inputs, reply })
                .collect(),
        })
        .collect();
    let certificate = Certificate {
        format: Certificate::FORMAT.into(),
        source: source.to_owned(),
        plan: model.plan,
        inputs: model.inputs,
        worlds: model.worlds,
        providers: model.providers,
        senders,
        nodes,
        cost: cost
            .try_into()
            .map_err(|_| Error::Limit("optimal cost exceeds u64".into()))?,
    };
    budget.check()?;
    Ok((certificate, stats))
}
