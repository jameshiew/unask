use std::collections::BTreeMap;
use std::fmt::{self, Display, Formatter};
use std::rc::Rc;

use serde::{Deserialize, Serialize};

use crate::{Error, Result};

#[derive(Clone, Debug, Hash, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub enum Value {
    Bool(bool),
    Int(i64),
    Symbol(String),
    Tuple(Vec<Value>),
    Table {
        #[serde(rename = "$table")]
        entries: Vec<(Value, Value)>,
    },
    Record(BTreeMap<String, Value>),
}

pub(crate) fn joined<T: Display>(items: &[T]) -> String {
    items
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(", ")
}

impl Display for Value {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Bool(v) => write!(f, "{v}"),
            Self::Int(n) => write!(f, "{n}"),
            Self::Symbol(s) => f.write_str(s),
            Self::Tuple(v) => write!(f, "({})", joined(v)),
            Self::Table { entries } => {
                let values = entries.iter().map(|(_, v)| v).collect::<Vec<_>>();
                write!(f, "[{}]", joined(&values))
            }
            Self::Record(fields) => {
                let fields = fields
                    .iter()
                    .map(|(k, v)| format!("{k}: {v}"))
                    .collect::<Vec<_>>();
                write!(f, "{{{}}}", joined(&fields))
            }
        }
    }
}

impl Value {
    fn cells(&self) -> usize {
        1 + match self {
            Self::Tuple(values) => values.iter().map(Self::cells).sum::<usize>(),
            Self::Record(fields) => fields.values().map(Self::cells).sum(),
            Self::Table { entries } => entries.iter().map(|(k, v)| k.cells() + v.cells()).sum(),
            _ => 0,
        }
    }

    pub(crate) fn matches(&self, input: &Self) -> bool {
        match (self, input) {
            (Self::Table { entries }, Self::Tuple(values)) => {
                entries.len() == values.len()
                    && entries.iter().zip(values).all(|((_, v), x)| v.matches(x))
            }
            (Self::Table { entries }, Self::Record(fields)) => {
                entries.len() == fields.len()
                    && entries
                        .iter()
                        .all(|(k, v)| fields.get(&k.to_string()).is_some_and(|x| v.matches(x)))
            }
            (Self::Tuple(a), Self::Tuple(b)) => {
                a.len() == b.len() && a.iter().zip(b).all(|(v, x)| v.matches(x))
            }
            (Self::Record(a), Self::Record(b)) => {
                a.len() == b.len()
                    && a.iter()
                        .all(|(k, v)| b.get(k).is_some_and(|x| v.matches(x)))
            }
            _ => self == input,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Type {
    Bool,
    Int(i64, i64),
    Enum(String, Rc<[String]>),
    Tuple(Vec<Type>),
    Record(Vec<(String, Type)>),
    Table(Box<Type>, Box<Type>),
}

impl Display for Type {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Bool => f.write_str("Bool"),
            Self::Int(lo, hi) => write!(f, "{lo}..{hi}"),
            Self::Enum(name, _) => f.write_str(name),
            Self::Tuple(types) => write!(f, "({})", joined(types)),
            Self::Record(fields) => {
                let fields = fields
                    .iter()
                    .map(|(k, t)| format!("{k}: {t}"))
                    .collect::<Vec<_>>();
                write!(f, "{{{}}}", joined(&fields))
            }
            Self::Table(key, val) => write!(f, "{key} -> {val}"),
        }
    }
}

const MAX_CELLS: usize = 4_000_000;

impl Type {
    pub const INTEGER: Self = Self::Int(i64::MIN, i64::MAX);

    pub fn check_size(&self) -> Result<()> {
        fn visit(ty: &Type, depth: usize, remaining: &mut usize) -> Result<()> {
            if depth > 48 || *remaining == 0 {
                return Err(Error::Limit("expanded type is too large".into()));
            }
            *remaining -= 1;
            match ty {
                Type::Record(fields) => {
                    for (_, t) in fields {
                        visit(t, depth + 1, remaining)?;
                    }
                }
                Type::Tuple(types) => {
                    for t in types {
                        visit(t, depth + 1, remaining)?;
                    }
                }
                Type::Table(key, value) => {
                    visit(key, depth + 1, remaining)?;
                    visit(value, depth + 1, remaining)?;
                }
                _ => {}
            }
            Ok(())
        }
        visit(self, 0, &mut 65_536)
    }

    pub fn compatible(&self, other: &Type) -> bool {
        match (self, other) {
            (Self::Int(..), Self::Int(..)) => true,
            (Self::Tuple(a), Self::Tuple(b)) => {
                a.len() == b.len() && a.iter().zip(b).all(|(a, b)| a.compatible(b))
            }
            (Self::Record(a), Self::Record(b)) => {
                a.len() == b.len()
                    && a.iter()
                        .all(|(key, ty)| b.iter().any(|(k, t)| key == k && ty.compatible(t)))
            }
            _ => self == other,
        }
    }

    pub fn widen(&mut self, other: &Type) {
        match (self, other) {
            (Self::Int(lo, hi), Self::Int(a, b)) => {
                *lo = (*lo).min(*a);
                *hi = (*hi).max(*b);
            }
            (Self::Tuple(a), Self::Tuple(b)) => {
                for (left, right) in a.iter_mut().zip(b) {
                    left.widen(right);
                }
            }
            (Self::Record(a), Self::Record(b)) => {
                for (name, left) in a {
                    if let Some((_, right)) = b.iter().find(|(key, _)| key == name) {
                        left.widen(right);
                    }
                }
            }
            _ => {}
        }
    }

    pub fn contains(&self, value: &Value) -> bool {
        match (self, value) {
            (Self::Bool, Value::Bool(_)) => true,
            (Self::Int(low, high), Value::Int(n)) => (low..=high).contains(&n),
            (Self::Enum(_, members), Value::Symbol(s)) => members.contains(s),
            (Self::Tuple(types), Value::Tuple(values)) => {
                types.len() == values.len()
                    && types.iter().zip(values).all(|(ty, v)| ty.contains(v))
            }
            (Self::Record(types), Value::Record(fields)) => {
                types.len() == fields.len()
                    && types
                        .iter()
                        .all(|(k, t)| fields.get(k).is_some_and(|v| t.contains(v)))
            }
            (Self::Table(key, val), Value::Table { entries }) => entries
                .iter()
                .all(|(k, v)| key.contains(k) && val.contains(v)),
            _ => false,
        }
    }

    pub fn values(&self, limit: usize) -> Result<Vec<Value>> {
        let limit = limit.min(MAX_CELLS);
        let too_large = || {
            Error::Limit(format!(
                "domain {self} exceeds the enumeration limit ({limit})"
            ))
        };
        if limit == 0 {
            return Err(too_large());
        }
        let values = match self {
            Self::Bool => vec![Value::Bool(false), Value::Bool(true)],
            Self::Int(lo, hi) => {
                if i128::from(*hi) - i128::from(*lo) >= limit as i128 {
                    return Err(too_large());
                }
                (*lo..=*hi).map(Value::Int).collect()
            }
            Self::Enum(_, names) => names.iter().cloned().map(Value::Symbol).collect(),
            Self::Tuple(types) => {
                let domains = domains(types.iter(), limit)?;
                product(&domains, limit, "tuple domain")?
                    .map(Value::Tuple)
                    .collect()
            }
            Self::Record(fields) => {
                let domains = domains(fields.iter().map(|(_, t)| t), limit)?;
                product(&domains, limit, "record domain")?
                    .map(|row| {
                        Value::Record(fields.iter().map(|(k, _)| k.clone()).zip(row).collect())
                    })
                    .collect()
            }
            Self::Table(input, output) => {
                let keys = input.values(limit)?;
                let values = output.values(limit)?;
                let count = checked_size(
                    std::iter::repeat_n(values.len(), keys.len()),
                    limit,
                    "function domain",
                )?;
                let width = keys[0].cells() + values[0].cells();
                if count.saturating_mul(keys.len()).saturating_mul(width) > MAX_CELLS {
                    return Err(too_large());
                }
                (0..count)
                    .map(|mut index| {
                        let mut entries = Vec::with_capacity(keys.len());
                        for key in keys.iter().rev() {
                            entries.push((key.clone(), values[index % values.len()].clone()));
                            index /= values.len();
                        }
                        entries.reverse();
                        Value::Table { entries }
                    })
                    .collect()
            }
        };
        if values.len() > limit {
            return Err(too_large());
        }
        Ok(values)
    }
}

pub fn domains<'a>(types: impl Iterator<Item = &'a Type>, limit: usize) -> Result<Vec<Vec<Value>>> {
    let mut capacity = limit;
    types
        .map(|ty| {
            let domain = ty.values(capacity)?;
            capacity /= domain.len();
            Ok(domain)
        })
        .collect()
}

pub fn checked_size(
    mut sizes: impl Iterator<Item = usize>,
    limit: usize,
    label: &str,
) -> Result<usize> {
    let count = sizes.try_fold(1usize, usize::checked_mul);
    count
        .filter(|n| *n <= limit)
        .ok_or_else(|| Error::Limit(format!("{label} exceeds the limit ({limit})")))
}

pub fn product<'a>(
    domains: &'a [Vec<Value>],
    limit: usize,
    label: &str,
) -> Result<impl ExactSizeIterator<Item = Vec<Value>> + Clone + 'a> {
    let count = checked_size(domains.iter().map(Vec::len), limit, label)?;
    let width: usize = domains.iter().map(|d| d[0].cells()).sum();
    if count.saturating_mul(width) > MAX_CELLS {
        return Err(Error::Limit(format!("{label} contains too many values")));
    }
    Ok((0..count).map(|mut index| {
        let mut row = Vec::with_capacity(domains.len());
        for values in domains.iter().rev() {
            row.push(values[index % values.len()].clone());
            index /= values.len();
        }
        row.reverse();
        row
    }))
}
