//! The join (`join.ts`, [PND-PROCJOIN]): several sources behind one node,
//! aligned onto one time base so a spec can read columns from more than
//! one of them.
//!
//! A joined binding is n sources → one aligned series, whose columns are
//! named `SOURCE:column` (or keep their plain names for the one source
//! [`JoinPolicy::keep_names`] names). Everything above the join is the
//! ordinary single-series graph.
//!
//! The policy has no default, and is in the join's id, because inner and
//! as-of give different answers on the same data:
//!
//! - **inner** keeps the timestamps every source has. A timestamp that
//!   repeats within a source has no single partner, so it is refused.
//! - **as-of** keeps every row of `base` and, for each other source, takes
//!   the latest row at or before that timestamp; before a source's first
//!   row its cells are missing. Row-wise, like pandas' `merge_asof`: a
//!   missing cell in the matched row stays missing.

use std::sync::Arc;

use pond_rs::{Column, ColumnKind, Key, TimeSeries};

use crate::error::{ErrorKind, ProcessError, Result};
use crate::identity::esc;
use crate::js::utf16_cmp;

/// Separates a binding key from a column in a joined graph's column names.
pub const SOURCE_SEPARATOR: char = ':';

/// How a joined binding lines its sources up.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JoinHow {
    /// Only the timestamps every source has.
    Inner,
    /// Every row of `base`; the others matched at or before each of them.
    Asof {
        /// The binding key whose rows are kept.
        base: String,
    },
}

/// A join's policy (`JoinPolicy` in `join.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JoinPolicy {
    /// How the sources are lined up.
    pub how: JoinHow,
    /// One source whose columns keep their own names (`close`, not
    /// `price:close`); every other source's are still qualified. In the id.
    pub keep_names: Option<String>,
}

impl JoinPolicy {
    /// An inner join.
    pub fn inner() -> Self {
        JoinPolicy {
            how: JoinHow::Inner,
            keep_names: None,
        }
    }

    /// An as-of join on `base`.
    pub fn asof(base: impl Into<String>) -> Self {
        JoinPolicy {
            how: JoinHow::Asof { base: base.into() },
            keep_names: None,
        }
    }

    /// Lets `source` keep its plain column names.
    pub fn keep_names(mut self, source: impl Into<String>) -> Self {
        self.keep_names = Some(source.into());
        self
    }
}

/// What a joined graph reports about its join.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JoinInfo {
    /// Content-addressed, policy included: `p1:join(AAPL+MSFT;how=inner)`.
    pub id: String,
    /// The policy it was bound with.
    pub policy: JoinPolicy,
    /// Binding keys, sorted.
    pub sources: Vec<String>,
}

fn quoted(keys: &[&str]) -> String {
    keys.iter()
        .map(|k| format!("'{k}'"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// Checks a joined binding's shape before anything is built. `sources` is
/// in the caller's order, which the messages list keys in.
pub fn check_join(sources: &[(String, Arc<TimeSeries>)], policy: &JoinPolicy) -> Result<()> {
    if sources.is_empty() {
        return Err(ProcessError::new(
            ErrorKind::Process,
            "a joined binding needs at least one source",
        ));
    }
    for (i, (key, series)) in sources.iter().enumerate() {
        if key.is_empty() || key.contains(SOURCE_SEPARATOR) {
            return Err(ProcessError::new(
                ErrorKind::Process,
                format!(
                    "binding key '{key}' must be non-empty and contain no '{SOURCE_SEPARATOR}' — columns are named '<key>{SOURCE_SEPARATOR}<column>'"
                ),
            ));
        }
        if sources[..i].iter().any(|(k, _)| k == key) {
            return Err(ProcessError::new(
                ErrorKind::Process,
                format!("binding key '{key}' is given twice"),
            ));
        }
        check_source(key, series)?;
    }
    let keys: Vec<&str> = sources.iter().map(|(k, _)| k.as_str()).collect();
    if let JoinHow::Asof { base } = &policy.how
        && !keys.contains(&base.as_str())
    {
        return Err(ProcessError::new(
            ErrorKind::Process,
            format!(
                "as-of join base '{base}' is not a source — sources are {}",
                quoted(&keys)
            ),
        ));
    }
    if let Some(keep) = &policy.keep_names {
        let Some((_, series)) = sources.iter().find(|(k, _)| k == keep) else {
            return Err(ProcessError::new(
                ErrorKind::Process,
                format!(
                    "join keepNames '{keep}' is not a source — sources are {}",
                    quoted(&keys)
                ),
            ));
        };
        for c in series.columns() {
            // A plain name with the separator in it could equal another
            // source's qualified one, and 'time' is the joined series' key.
            if c.name().contains(SOURCE_SEPARATOR) || c.name() == "time" {
                return Err(ProcessError::new(
                    ErrorKind::Process,
                    format!(
                        "source '{keep}' column '{}' cannot keep its name in a join — a kept name must not contain '{SOURCE_SEPARATOR}' or be 'time'",
                        c.name()
                    ),
                ));
            }
        }
    }
    Ok(())
}

/// One source's shape: time-keyed, number or string value columns.
pub fn check_source(key: &str, series: &TimeSeries) -> Result<()> {
    if !matches!(series.key(), Key::Time(_)) {
        let kind = series.schema()[0].kind.as_str();
        return Err(ProcessError::new(
            ErrorKind::Process,
            format!(
                "source '{key}' is keyed by '{kind}' — a join aligns on timestamps, so every source must be 'time'-keyed"
            ),
        ));
    }
    for c in series.columns() {
        let kind = c.kind();
        if kind != ColumnKind::Number && kind != ColumnKind::String {
            return Err(ProcessError::new(
                ErrorKind::Process,
                format!(
                    "source '{key}' column '{}' is '{}' — a joined binding carries number and string columns only",
                    c.name(),
                    kind.as_str()
                ),
            ));
        }
    }
    Ok(())
}

/// The join's id. Sources are sorted, so the order they are given in does
/// not matter.
pub fn join_id(sources: &[String], policy: &JoinPolicy) -> String {
    let mut names: Vec<&String> = sources.iter().collect();
    names.sort_by(|a, b| utf16_cmp(a, b));
    let names = names.iter().map(|n| esc(n)).collect::<Vec<_>>().join("+");
    let mut params = match &policy.how {
        JoinHow::Asof { base } => format!("base={},how=asof", esc(base)),
        JoinHow::Inner => "how=inner".to_string(),
    };
    if let Some(keep) = &policy.keep_names {
        params.push_str(&format!(",keepNames={}", esc(keep)));
    }
    format!("p1:join({names};{params})")
}

/// The aligned result: keys, plus one row index per source (`-1` = none),
/// in the order of the sources it was built from.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Alignment {
    pub keys: Vec<i64>,
    pub rows: Vec<Vec<i64>>,
}

/// Lines sources up onto one time base. `O(Σ rows)`: every source is
/// already sorted by key, so both policies are a pointer walk.
pub(crate) fn align(
    sources: &[(String, Arc<TimeSeries>)],
    policy: &JoinPolicy,
) -> Result<Alignment> {
    let keyed: Vec<&[i64]> = sources.iter().map(|(_, s)| s.key().begin()).collect();

    if let JoinHow::Asof { base } = &policy.how {
        let b = sources
            .iter()
            .position(|(k, _)| k == base)
            .expect("checked: the base is a source");
        let base_keys = keyed[b];
        let rows = keyed
            .iter()
            .enumerate()
            .map(|(s, ks)| {
                if s == b {
                    return (0..base_keys.len() as i64).collect();
                }
                let mut j: i64 = -1;
                base_keys
                    .iter()
                    .map(|t| {
                        while ((j + 1) as usize) < ks.len() && ks[(j + 1) as usize] <= *t {
                            j += 1;
                        }
                        j
                    })
                    .collect()
            })
            .collect();
        return Ok(Alignment {
            keys: base_keys.to_vec(),
            rows,
        });
    }

    for ((name, _), ks) in sources.iter().zip(&keyed) {
        if let Some(w) = ks.windows(2).find(|w| w[0] == w[1]) {
            return Err(ProcessError::new(
                ErrorKind::Process,
                format!(
                    "source '{name}' repeats timestamp {} — an inner join has no single partner for it",
                    crate::context::iso_string(w[1])
                ),
            ));
        }
    }
    // k-way intersection: advance every pointer to the largest current key
    // until they agree.
    let mut at = vec![0usize; keyed.len()];
    let mut keys = vec![];
    let mut picks: Vec<Vec<i64>> = vec![vec![]; keyed.len()];
    'outer: loop {
        let mut hi = i64::MIN;
        for (s, ks) in keyed.iter().enumerate() {
            let Some(&k) = ks.get(at[s]) else {
                break 'outer;
            };
            hi = hi.max(k);
        }
        let mut agree = true;
        for (s, ks) in keyed.iter().enumerate() {
            while at[s] < ks.len() && ks[at[s]] < hi {
                at[s] += 1;
            }
            let Some(&k) = ks.get(at[s]) else {
                break 'outer;
            };
            if k != hi {
                agree = false;
            }
        }
        if !agree {
            continue;
        }
        keys.push(hi);
        for (s, pick) in picks.iter_mut().enumerate() {
            pick.push(at[s] as i64);
            at[s] += 1;
        }
    }
    Ok(Alignment { keys, rows: picks })
}

/// The joined name of `column` from `source`.
pub(crate) fn joined_name(source: &str, column: &str, keep: Option<&str>) -> String {
    if keep == Some(source) {
        column.to_string()
    } else {
        format!("{source}{SOURCE_SEPARATOR}{column}")
    }
}

/// Builds the aligned series: one `SOURCE:column` per source column, or the
/// plain name for the kept source. Sources are taken in the order given
/// (sorted by key, as the graph keeps them).
pub(crate) fn assemble_joined(
    sources: &[(String, Arc<TimeSeries>)],
    alignment: &Alignment,
    name: &str,
    keep: Option<&str>,
) -> Result<TimeSeries> {
    let mut columns = vec![];
    for ((source, series), rows) in sources.iter().zip(&alignment.rows) {
        for column in series.columns() {
            let joined = joined_name(source, column.name(), keep);
            let built = match column.kind() {
                ColumnKind::Number => {
                    let src = column.numbers().expect("a number column").values();
                    let values: Vec<f64> = rows
                        .iter()
                        .map(|&r| if r < 0 { f64::NAN } else { src[r as usize] })
                        .collect();
                    Column::optional(joined, values)
                }
                _ => {
                    let src = column.strings().expect("checked: a string column");
                    let values: Vec<Option<&str>> = rows
                        .iter()
                        .map(|&r| if r < 0 { None } else { src.get(r as usize) })
                        .collect();
                    Column::optional(joined, values)
                }
            };
            columns.push(built);
        }
    }
    TimeSeries::new(name, alignment.keys.clone(), columns)
        .map_err(|e| ProcessError::new(ErrorKind::Process, e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn series(name: &str, times: &[i64], values: &[f64]) -> (String, Arc<TimeSeries>) {
        (
            name.to_string(),
            Arc::new(
                TimeSeries::new(
                    name,
                    times.to_vec(),
                    vec![Column::optional("close", values.to_vec())],
                )
                .unwrap(),
            ),
        )
    }

    #[test]
    fn asof_keeps_every_base_row_and_matches_at_or_before() {
        let a = series("A", &[1, 2, 3, 4], &[10.0, 20.0, 30.0, 40.0]);
        let b = series("B", &[2, 4, 5], &[1.0, 2.0, 3.0]);
        let al = align(&[a, b], &JoinPolicy::asof("A")).unwrap();
        assert_eq!(al.keys, vec![1, 2, 3, 4]);
        assert_eq!(al.rows, vec![vec![0, 1, 2, 3], vec![-1, 0, 0, 1]]);
    }

    #[test]
    fn inner_keeps_shared_timestamps_and_refuses_repeats() {
        let a = series("A", &[1, 2, 3, 4], &[10.0, 20.0, 30.0, 40.0]);
        let b = series("B", &[2, 4, 5], &[1.0, 2.0, 3.0]);
        let al = align(&[a.clone(), b], &JoinPolicy::inner()).unwrap();
        assert_eq!(al.keys, vec![2, 4]);
        assert_eq!(al.rows, vec![vec![1, 3], vec![0, 1]]);
        let twice = series("C", &[1, 1], &[1.0, 2.0]);
        let e = align(&[a, twice], &JoinPolicy::inner()).unwrap_err();
        assert_eq!(
            e.message,
            "source 'C' repeats timestamp 1970-01-01T00:00:00.001Z — an inner join has no single partner for it"
        );
    }

    #[test]
    fn ids_name_the_policy() {
        let keys = vec!["price".to_string(), "MSFT".to_string()];
        assert_eq!(
            join_id(&keys, &JoinPolicy::asof("price").keep_names("price")),
            "p1:join(MSFT+price;base=price,how=asof,keepNames=price)"
        );
        assert_eq!(
            join_id(&keys, &JoinPolicy::inner()),
            "p1:join(MSFT+price;how=inner)"
        );
    }
}
