use std::panic::{AssertUnwindSafe, catch_unwind};

use crate::{Format, cases};

/// A case a format cannot pass: the case's name and the text its failure must carry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Gap {
    /// The case's name, as [`cases`] lists it.
    pub case: &'static str,
    /// What the failure's message must contain.
    pub text: &'static str,
}

/// Runs `case`, holding it to the gap list: a case with no gap must pass; a gapped case must fail with the gap's text,
/// and a gapped case that passes is an error (the gap closed, so its entry and the count go).
///
/// # Errors
///
/// What was wrong, as text.
pub fn check_case(gaps: &[Gap], name: &str, case: impl FnOnce()) -> Result<(), String> {
    let outcome = catch_unwind(AssertUnwindSafe(case));
    let gap = gaps.iter().find(|g| g.case == name);
    match (outcome, gap) {
        (Ok(()), None) => Ok(()),
        (Err(panic), None) => Err(format!("{name}: {}", message(&*panic))),
        (Ok(()), Some(gap)) => Err(format!(
            "{name}: listed as a gap ({:?}) but it passes: remove the gap",
            gap.text
        )),
        (Err(panic), Some(gap)) => {
            let text = message(&*panic);
            if text.contains(gap.text) {
                Ok(())
            } else {
                Err(format!(
                    "{name}: listed as a gap ({:?}) but it fails with another message: {text}",
                    gap.text
                ))
            }
        }
    }
}

fn message(panic: &(dyn std::any::Any + Send)) -> String {
    panic
        .downcast_ref::<String>()
        .cloned()
        .or_else(|| panic.downcast_ref::<&str>().map(|s| (*s).to_owned()))
        .unwrap_or_else(|| "a panic with no text".to_owned())
}

/// The ratchet of `format`: `gaps` is its gap list and `expected` the count `gaps = N` says. The list must have that
/// length and every gap must name a case `format` has.
///
/// # Errors
///
/// Every way the list is not what the ratchet says.
pub fn ratchet(format: Format, gaps: &[Gap], expected: usize) -> Result<(), Vec<String>> {
    let names: Vec<&str> = cases(format).iter().map(|(name, _)| *name).collect();
    let mut problems = Vec::new();
    if gaps.len() != expected {
        problems.push(format!(
            "{} gaps are listed and the ratchet says {expected}",
            gaps.len()
        ));
    }
    for gap in gaps {
        if !names.contains(&gap.case) {
            problems.push(format!(
                "a gap names the case {:?}, which does not exist",
                gap.case
            ));
        }
    }
    if problems.is_empty() {
        Ok(())
    } else {
        Err(problems)
    }
}
