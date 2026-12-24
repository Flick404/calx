//! Writes the conformance corpus as an .xlsx file with Calx's own writer.
//!
//! Opening that file in another spreadsheet program, recalculating and
//! saving it, then running `calx-cli verify` on the result, checks the
//! writer and the reader end to end.
//!
//! ```text
//! cargo run -p calx-io --example corpus_xlsx -- tools/conformance/corpus.tsv out.xlsx
//! ```

use calx_core::{parse_cell, Workbook};

fn main() {
    let mut args = std::env::args().skip(1);
    let corpus = args
        .next()
        .expect("usage: corpus_xlsx <corpus.tsv> <out.xlsx>");
    let out = args
        .next()
        .expect("usage: corpus_xlsx <corpus.tsv> <out.xlsx>");
    let text = std::fs::read_to_string(&corpus).expect("cannot read the corpus");
    let mut wb = Workbook::new();
    wb.rename_sheet(0, "T").unwrap();
    wb.set_recording(false);
    wb.set_clock(Some(45_658.5));
    let mut row = 0u32;
    for line in text.lines() {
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
            // Formulas go in column A, leaving room below for nothing to spill into.
            wb.set_input(0, row, 0, line.trim_start_matches('~'))
                .expect("corpus formula");
            row += 1;
        }
    }
    wb.recalc();
    let bytes = calx_io::write_xlsx(&wb).expect("write failed");
    std::fs::write(&out, bytes).expect("cannot write the output file");
    println!("wrote {out}: {row} formulas");
}
