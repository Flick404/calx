//! Evaluates a formula corpus and prints the results as JSON lines.
//!
//! Used by `tools/conformance/run.py`, which feeds the same formulas to a
//! reference spreadsheet and compares the answers.
//!
//! ```text
//! cargo run -p calx-core --example dump -- tools/conformance/corpus.tsv
//! ```
//!
//! Corpus format, one item per line:
//!
//! ```text
//! # a comment
//! @D!A1 := 3           a fixture cell: sheet!cell, then what to type into it
//! =SUM(D!A1:A10)       a formula; formulas go down column A of sheet "T"
//! ~=AND("x",TRUE)      the same, but entered as an ordinary (non-array) formula
//! ```

use calx_core::{parse_cell, Value, Workbook};

fn json_string(s: &str) -> String {
    let mut out = String::from("\"");
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if (c as u32) < 0x20 || (c as u32) > 0x7e => {
                let mut buf = [0u16; 2];
                for unit in c.encode_utf16(&mut buf) {
                    out.push_str(&format!("\\u{unit:04x}"));
                }
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn json_value(v: &Value) -> String {
    match v {
        Value::Empty => "\"t\":\"z\",\"v\":null".to_string(),
        Value::Number(n) => format!("\"t\":\"n\",\"v\":{n}"),
        Value::Text(s) => format!("\"t\":\"s\",\"v\":{}", json_string(s)),
        Value::Bool(b) => format!("\"t\":\"b\",\"v\":{b}"),
        Value::Error(e) => format!("\"t\":\"e\",\"v\":{}", json_string(e.as_str())),
        Value::Array(a) => json_value(a.get(0, 0)),
    }
}

fn main() {
    let path = std::env::args().nth(1).expect("usage: dump <corpus.tsv>");
    let text = std::fs::read_to_string(&path).expect("cannot read the corpus");
    let mut wb = Workbook::new();
    wb.rename_sheet(0, "T").unwrap();
    wb.set_recording(false);
    // A fixed clock keeps date functions reproducible.
    wb.set_clock(Some(45_658.5));
    let mut fixtures: Vec<(String, String, usize, u32, u32)> = Vec::new();
    let mut formulas: Vec<(u32, String, bool)> = Vec::new();
    let mut row = 0u32;
    for line in text.lines() {
        let line = line.trim_end_matches('\r');
        if line.trim().is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(rest) = line.strip_prefix('@') {
            let (target, input) = rest
                .split_once(" := ")
                .or_else(|| rest.split_once('\t'))
                .unwrap_or((rest, ""));
            let (sheet, cell) = target.split_once('!').expect("fixture needs sheet!cell");
            let index = match wb.sheet_index(sheet) {
                Some(i) => i,
                None => wb.add_sheet(sheet).unwrap(),
            };
            let (r, c) = parse_cell(cell).expect("bad fixture cell");
            wb.set_input(index, r, c, input).expect("bad fixture input");
            fixtures.push((sheet.to_string(), cell.to_string(), index, r, c));
        } else {
            // A leading `~` asks the reference program to treat the formula
            // as an ordinary one rather than an array formula.
            let ok = wb
                .set_input(0, row, 0, line.trim_start_matches('~'))
                .is_ok();
            formulas.push((row, line.to_string(), ok));
            row += 1;
        }
    }
    wb.recalc();
    for (sheet, cell, index, r, c) in &fixtures {
        let style = wb.style(*index, *r, *c);
        println!(
            "{{\"k\":\"fx\",\"sheet\":{},\"cell\":{},\"fmt\":{},{}}}",
            json_string(sheet),
            json_string(cell),
            json_string(&style.num_fmt),
            json_value(wb.value(*index, *r, *c))
        );
    }
    for (r, src, ok) in &formulas {
        if !*ok {
            println!(
                "{{\"k\":\"bad\",\"row\":{},\"src\":{}}}",
                r + 1,
                json_string(src)
            );
            continue;
        }
        let cell = wb.cell(0, *r, 0).expect("formula cell");
        let xlsx = cell
            .formula
            .as_ref()
            .map(|f| wb.print_expr(&f.expr, true))
            .unwrap_or_default();
        println!(
            "{{\"k\":\"f\",\"row\":{},\"src\":{},\"xlsx\":{},{}}}",
            r + 1,
            json_string(src),
            json_string(&xlsx),
            json_value(&cell.value)
        );
    }
}
