mod certificate;
mod eval;
mod lower;
mod model;
mod runtime;
mod search;
mod syntax;
mod value;

use std::time::{Duration, Instant};

pub use certificate::{Action, Branch, Certificate, Node, SenderTable, TableRow};
pub use model::{Input, Provider, Question};
pub use runtime::{Exchange, Session, Transcript};
pub use search::Stats;
pub use value::Value;

#[derive(Debug)]
pub struct Program {
    certificate: Certificate,
}

impl Program {
    pub fn certificate(&self) -> &Certificate {
        &self.certificate
    }
}

pub fn compile(source: &str) -> Result<Program> {
    compile_with(source, None, &Limits::default()).map(|(program, _)| program)
}

pub fn compile_with(source: &str, plan: Option<&str>, limits: &Limits) -> Result<(Program, Stats)> {
    let budget = Budget::new(limits);
    let model = model::Model::build(source, plan, &budget)?;
    let (certificate, stats) = search::synthesize(model, source, &budget)?;
    Ok((Program { certificate }, stats))
}

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{line}:{column}: {message}")]
    Source {
        line: usize,
        column: usize,
        message: String,
    },
    #[error("{0}")]
    Model(String),
    #[error("impossible: {reason}")]
    Impossible { reason: String },
    #[error("unknown: {0}")]
    Limit(String),
    #[error("invalid certificate: {0}")]
    Certificate(String),
    #[error("{0}")]
    Input(String),
}

#[derive(Debug, Clone)]
pub struct Limits {
    pub max_worlds: usize,
    pub max_tables: usize,
    pub max_states: usize,
    pub timeout: Option<Duration>,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_worlds: 65_536,
            max_tables: 1_048_576,
            max_states: 1_000_000,
            timeout: None,
        }
    }
}

struct Budget<'a> {
    limits: &'a Limits,
    start: Instant,
}

impl<'a> Budget<'a> {
    fn new(limits: &'a Limits) -> Self {
        Self {
            limits,
            start: Instant::now(),
        }
    }

    fn check(&self) -> Result<()> {
        if self
            .limits
            .timeout
            .is_some_and(|d| self.start.elapsed() >= d)
        {
            Err(Error::Limit("compilation timed out".into()))
        } else {
            Ok(())
        }
    }
}
