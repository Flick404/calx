//! Checks Calx against recorded results from a reference spreadsheet
//! program (Microsoft Excel).
//!
//! `tools/conformance/corpus.tsv` holds the formulas. `tools/conformance/run.py`
//! ran them through the reference program and recorded what it answered
//! in `tests/data/reference_results.tsv`. This test evaluates the same
//! corpus with Calx and insists on the same answers, except for the
//! handful of deliberate differences listed, with reasons, in
//! `tools/conformance/known_differences.tsv`.

use std::collections::HashMap;

use calx_core::{parse_cell, Value, Workbook};

const CORPUS: &str = include_str!("../../../tools/conformance/corpus.tsv");
const REFERENCE: &str = include_str!("data/reference_results.tsv");
const KNOWN: &str = include_str!("../../../tools/conformance/known_differences.tsv");

/// Builds the corpus workbook the same way `examples/dump.rs` does.
fn evaluate_corpus() -> Vec<(String, Value)> {
    let mut wb = Workbook::new();
    wb.rename_sheet(0, "T").unwrap();
    wb.set_recording(false);
    wb.set_clock(Some(45_658.5));
    let mut formulas: Vec<(u32, String)> = Vec::new();
    let mut row = 0u32;
    for line in CORPUS.lines() {
        let line = line.trim_end_matches('\r');
        if line.trim().is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(rest) = line.strip_prefix('@') {
            let (target, input) = rest.split_once(" := ").unwrap_or((rest, ""));
            let (sheet, cell) = target.split_once('!').expect("fixture needs sheet!cell");
            let index = match wb.sheet_index(sheet) {
                Some(i) => i,
                None => wb.add_sheet(sheet).unwrap(),
            };
            let (r, c) = parse_cell(cell).expect("bad fixture cell");
            wb.set_input(index, r, c, input).expect("bad fixture input");
        } else {
            wb.set_input(0, row, 0, line.trim_start_matches('~'))
                .unwrap_or_else(|e| panic!("corpus formula does not parse: {line}: {e}"));
            formulas.push((row, line.to_string()));
            row += 1;
        }
    }
    wb.recalc();
    formulas
        .into_iter()
        .map(|(r, src)| (src, wb.value(0, r, 0).clone()))
        .collect()
}

fn agrees(calx: &Value, kind: &str, expected: &str) -> bool {
    match (kind, calx) {
        ("n", Value::Number(x)) => {
            let y: f64 = expected.parse().expect("reference number");
            *x == y || (x - y).abs() <= 1e-11 || (x - y).abs() <= 1e-9 * x.abs().max(y.abs())
        }
        ("s", Value::Text(s)) => s.replace('\n', "\\n") == expected,
        ("s", Value::Empty) => expected.is_empty(),
        ("b", Value::Bool(b)) => expected == if *b { "TRUE" } else { "FALSE" },
        ("e", Value::Error(e)) => e.as_str() == expected,
        _ => false,
    }
}

fn show(v: &Value) -> String {
    match v {
        Value::Empty => "(empty)".to_string(),
        Value::Number(n) => format!("{n}"),
        Value::Text(s) => format!("\"{s}\""),
        Value::Bool(b) => if *b { "TRUE" } else { "FALSE" }.to_string(),
        Value::Error(e) => e.as_str().to_string(),
        Value::Array(_) => "(array)".to_string(),
    }
}

#[test]
fn calx_matches_the_reference_program() {
    let known: HashMap<&str, &str> = KNOWN
        .lines()
        .filter(|l| !l.starts_with('#') && !l.trim().is_empty())
        .filter_map(|l| l.split_once('\t'))
        .collect();
    let reference: Vec<(&str, &str, &str)> = REFERENCE
        .lines()
        .filter(|l| !l.starts_with('#') && !l.trim().is_empty())
        .map(|l| {
            let mut parts = l.splitn(3, '\t');
            (
                parts.next().unwrap_or(""),
                parts.next().unwrap_or(""),
                parts.next().unwrap_or(""),
            )
        })
        .collect();
    let results = evaluate_corpus();
    assert_eq!(
        results.len(),
        reference.len(),
        "the corpus and the recorded results are out of step; re-run tools/conformance/run.py"
    );

    let mut checked = 0usize;
    let mut failures: Vec<String> = Vec::new();
    let mut stale: Vec<&str> = Vec::new();
    for ((src, value), (ref_src, kind, expected)) in results.iter().zip(&reference) {
        assert_eq!(
            src, ref_src,
            "the corpus and the recorded results are out of step"
        );
        if *kind == "x" {
            continue; // the reference program would not accept this formula
        }
        checked += 1;
        let same = agrees(value, kind, expected);
        match (same, known.get(src.as_str())) {
            (true, None) | (false, Some(_)) => {}
            (true, Some(_)) => stale.push(ref_src),
            (false, None) => failures.push(format!(
                "{src}\n    calx: {}\n    reference: {expected} ({kind})",
                show(value)
            )),
        }
    }
    assert!(
        failures.is_empty(),
        "{} of {checked} formulas differ from the reference program:\n{}",
        failures.len(),
        failures.join("\n")
    );
    assert!(
        stale.is_empty(),
        "these are listed as known differences but now agree: {stale:?}"
    );
    assert!(
        checked > 1000,
        "expected the full corpus, checked only {checked}"
    );
    println!(
        "{checked} formulas checked, {} known differences",
        known.len()
    );
}
