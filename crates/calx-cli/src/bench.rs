//! `calx-cli bench`: times the engine on generated sheets.
//!
//! The sheets can be saved, so that another spreadsheet program can be timed
//! on exactly the same cells (`tools/bench/against_excel.py` does that).

use std::time::Instant;

use calx_core::{cell_name, col_name, Value, Workbook};

use crate::{show_value, split_args};

/// A generated sheet.
struct Sheet {
    wb: Workbook,
    formulas: usize,
    /// Cells that sum up the sheet. They are printed so that another
    /// program's results on the saved file can be compared with these.
    checks: Vec<(u32, u32)>,
    /// Inputs to change one at a time: row, column and the first new value.
    edits: Vec<(u32, u32, f64)>,
}

fn formula(wb: &mut Workbook, row: u32, col: u32, text: &str) -> Result<(), String> {
    wb.set_formula(0, row, col, text).map_err(|e| e.to_string())
}

/// Three inputs and four formulas a row: arithmetic, a condition, text and
/// a running total, with three summaries over the whole column.
fn mixed(rows: u32) -> Result<Sheet, String> {
    let mut wb = Workbook::new();
    wb.set_recording(false);
    for r in 0..rows {
        let n = r + 1;
        wb.set_value(0, r, 0, Value::Number((r % 97) as f64 + 1.0));
        wb.set_value(0, r, 1, Value::Number((r % 13) as f64 * 1.5));
        wb.set_value(
            0,
            r,
            2,
            Value::text(["north", "south", "east", "west"][(r % 4) as usize]),
        );
        formula(&mut wb, r, 3, &format!("A{n}*B{n}"))?;
        formula(&mut wb, r, 4, &format!("IF(D{n}>100,D{n}*0.9,D{n})"))?;
        formula(&mut wb, r, 5, &format!("ROUND(E{n}/A{n},2)&\" \"&C{n}"))?;
        let above = if r == 0 {
            "0".to_string()
        } else {
            format!("G{r}")
        };
        formula(&mut wb, r, 6, &format!("{above}+E{n}"))?;
    }
    formula(&mut wb, 0, 8, &format!("SUM(E1:E{rows})"))?;
    formula(
        &mut wb,
        1,
        8,
        &format!("SUMIF(C1:C{rows},\"north\",E1:E{rows})"),
    )?;
    formula(&mut wb, 2, 8, &format!("AVERAGE(D1:D{rows})"))?;
    Ok(Sheet {
        wb,
        formulas: rows as usize * 4 + 3,
        checks: vec![(0, 8), (1, 8), (2, 8), (rows - 1, 6)],
        // An input near the top: its row, the running total below it and the
        // summaries follow. And one near the bottom: a handful of cells follow.
        edits: vec![(10, 0, 1234.0), (rows - 5, 1, 7.0)],
    })
}

/// A table of `rows` keys in no particular order, with one exact-match
/// VLOOKUP and one INDEX/MATCH into it for every key.
fn lookup(rows: u32) -> Result<Sheet, String> {
    let mut wb = Workbook::new();
    wb.set_recording(false);
    // Two different shuffles of the keys (the multipliers are primes).
    let key = |r: u32, by: u64| format!("K{:06}", (r as u64 * by + 12_345) % rows as u64);
    for r in 0..rows {
        let n = r + 1;
        wb.set_value(0, r, 0, Value::text(key(r, 7_919)));
        wb.set_value(0, r, 1, Value::Number((r % 1000) as f64 * 0.25 + 1.0));
        wb.set_value(0, r, 3, Value::text(key(r, 104_729)));
        formula(
            &mut wb,
            r,
            4,
            &format!("VLOOKUP(D{n},$A$1:$B${rows},2,FALSE)"),
        )?;
        formula(
            &mut wb,
            r,
            5,
            &format!("INDEX($B$1:$B${rows},MATCH(D{n},$A$1:$A${rows},0))"),
        )?;
    }
    formula(&mut wb, 0, 7, &format!("SUM(E1:E{rows})"))?;
    formula(&mut wb, 1, 7, &format!("SUM(F1:F{rows})"))?;
    Ok(Sheet {
        wb,
        formulas: rows as usize * 2 + 2,
        checks: vec![(0, 7), (1, 7)],
        // One value in the table: every lookup names the whole table, so all of them follow.
        edits: vec![(5, 1, 99.0)],
    })
}

/// `rows` rows of category, region and amount, summed up by a block of
/// SUMIFS, COUNTIFS and AVERAGEIFS that each read every row.
fn sumifs(rows: u32) -> Result<Sheet, String> {
    let mut wb = Workbook::new();
    wb.set_recording(false);
    let regions = ["north", "south", "east", "west"];
    for r in 0..rows {
        wb.set_value(
            0,
            r,
            0,
            Value::text(format!("cat{:02}", r as u64 * 31 % 100)),
        );
        wb.set_value(0, r, 1, Value::text(regions[((r / 3) % 4) as usize]));
        wb.set_value(0, r, 2, Value::Number((r % 977) as f64 * 0.5 + 1.0));
    }
    // The summary: categories down column E, regions across F1:I1.
    for (k, region) in regions.iter().enumerate() {
        wb.set_value(0, 0, 5 + k as u32, Value::text(region));
    }
    for i in 0..100u32 {
        let row = i + 1;
        let n = row + 1;
        wb.set_value(0, row, 4, Value::text(format!("cat{i:02}")));
        for k in 0..4u32 {
            let col = col_name(5 + k);
            formula(
                &mut wb,
                row,
                5 + k,
                &format!("SUMIFS($C$1:$C${rows},$A$1:$A${rows},$E{n},$B$1:$B${rows},{col}$1)"),
            )?;
        }
        formula(&mut wb, row, 9, &format!("COUNTIFS($A$1:$A${rows},$E{n})"))?;
        formula(
            &mut wb,
            row,
            10,
            &format!("AVERAGEIFS($C$1:$C${rows},$A$1:$A${rows},$E{n})"),
        )?;
    }
    formula(&mut wb, 0, 12, "SUM(F2:K101)")?;
    Ok(Sheet {
        wb,
        formulas: 601,
        checks: vec![(0, 12)],
        // One amount: every SUMIFS and AVERAGEIFS reads the column, so they all follow.
        edits: vec![(10, 2, 5000.0)],
    })
}

/// Runs `f` and returns its result with the time it took, in milliseconds.
fn timed<T>(f: impl FnOnce() -> T) -> (T, f64) {
    let started = Instant::now();
    let out = f();
    (out, started.elapsed().as_secs_f64() * 1e3)
}

/// The quickest of the samples.
fn best(samples: &[f64]) -> f64 {
    samples.iter().copied().fold(f64::INFINITY, f64::min)
}

fn median(samples: &mut [f64]) -> f64 {
    samples.sort_by(|a, b| a.total_cmp(b));
    match samples.len() {
        0 => 0.0,
        n if n % 2 == 1 => samples[n / 2],
        n => (samples[n / 2 - 1] + samples[n / 2]) / 2.0,
    }
}

fn line(label: &str, ms: f64, note: &str) {
    let digits = if ms < 10.0 { 3 } else { 1 };
    if note.is_empty() {
        println!("  {label:<46}{ms:>10.digits$} ms");
    } else {
        println!("  {label:<46}{ms:>10.digits$} ms   ({note})");
    }
}

pub fn run(args: &[String]) -> Result<(), String> {
    let (positional, options) = split_args(
        args,
        &["--sheet", "--repeat", "--save", "--read", "--pause"],
    );
    let trace = options.contains_key("--trace");
    let repeat: usize = match options.get("--repeat") {
        Some(v) => v
            .parse()
            .ok()
            .filter(|n| *n >= 1)
            .ok_or_else(|| format!("`{v}` is not a number of runs"))?,
        None => 5,
    };
    // A rest before each timed recalculation, to time the first one after
    // the program has sat idle rather than one in a row of many.
    let pause = match options.get("--pause") {
        Some(v) => {
            let ms: u64 = v
                .parse()
                .map_err(|_| format!("`{v}` is not a number of milliseconds"))?;
            std::time::Duration::from_millis(ms)
        }
        None => std::time::Duration::ZERO,
    };
    let rest = || {
        if !pause.is_zero() {
            std::thread::sleep(pause);
        }
    };
    if let Some(path) = options.get("--read") {
        return read(path, repeat);
    }
    let kind = options.get("--sheet").copied().unwrap_or("mixed");
    let rows: u32 = match positional.first() {
        Some(a) => a.parse().map_err(|_| format!("`{a}` is not a row count"))?,
        None if kind == "lookup" => 20_000,
        None => 100_000,
    };
    if !(200..=1_000_000).contains(&rows) {
        return Err("bench takes between 200 and 1000000 rows".into());
    }
    let (sheet, built) = timed(|| match kind {
        "mixed" => mixed(rows),
        "lookup" => lookup(rows),
        "sumifs" => sumifs(rows),
        other => Err(format!(
            "there is no `{other}` sheet; the choices are mixed, lookup and sumifs"
        )),
    });
    let Sheet {
        mut wb,
        formulas,
        checks,
        edits,
    } = sheet?;

    let ((), first) = timed(|| wb.recalc());
    let check = checks
        .iter()
        .map(|&(r, c)| format!("{}={}", cell_name(r, c), show_value(wb.value(0, r, c))))
        .collect::<Vec<_>>()
        .join(" ");

    let mut samples: Vec<f64> = (0..repeat)
        .map(|_| {
            rest();
            timed(|| wb.recalc_all()).1
        })
        .collect();
    let full_best = best(&samples);
    let full = median(&mut samples);

    // Writing and reading come before the edits, so that a saved file holds
    // the sheet as it was generated.
    let save_to = options.get("--save").copied();
    let mut samples = Vec::new();
    let mut bytes = Vec::new();
    for _ in 0..repeat {
        let (out, ms) = timed(|| -> Result<Vec<u8>, String> {
            let bytes = calx_io::write_xlsx(&wb).map_err(|e| e.to_string())?;
            if let Some(path) = save_to {
                std::fs::write(path, &bytes).map_err(|e| format!("{path}: {e}"))?;
            }
            Ok(bytes)
        });
        bytes = out?;
        samples.push(ms);
    }
    let written = median(&mut samples);
    let mut samples = Vec::new();
    for _ in 0..repeat {
        let (out, ms) = timed(|| calx_io::read_xlsx(&bytes));
        out.map_err(|e| e.to_string())?;
        samples.push(ms);
    }
    let read_back = median(&mut samples);

    println!("{kind} sheet: {rows} rows, {formulas} formulas; each time is the median of {repeat}");
    line("build the sheet", built, "");
    line("first recalculation", first, "");
    let rate = formulas as f64 / (full / 1e3);
    let rate = if rate >= 1e6 {
        format!(
            "{:.1} million formulas a second; quickest run {full_best:.3} ms",
            rate / 1e6
        )
    } else {
        format!("{rate:.0} formulas a second; quickest run {full_best:.3} ms")
    };
    line("recalculate everything", full, &rate);
    for &(r, c, value) in &edits {
        let mut samples = Vec::new();
        let mut follow = 0;
        for i in 0..repeat {
            rest();
            let ((), ms) = timed(|| {
                wb.set_value(0, r, c, Value::Number(value + i as f64));
                wb.recalc();
            });
            follow = wb.stats().dirty;
            samples.push(ms);
        }
        let quickest = best(&samples);
        line(
            &format!(
                "change {} to {value} ({follow} formulas follow)",
                cell_name(r, c)
            ),
            median(&mut samples),
            &format!("quickest run {quickest:.3} ms"),
        );
    }
    let size = format!("{:.1} MB", bytes.len() as f64 / 1e6);
    line("write .xlsx", written, &size);
    line("read .xlsx and recalculate", read_back, "");
    println!("  check {check}");
    if trace {
        // Where a full recalculation spends its time: the quickest of each part.
        let mut best: Vec<(String, f64, usize)> = Vec::new();
        calx_core::trace::enable(true);
        for _ in 0..repeat.max(5) {
            wb.recalc_all();
            // Parts that occur more than once in a pass (single formulas) are added up.
            let mut pass: Vec<(String, f64, usize)> = Vec::new();
            for (label, ms) in calx_core::trace::take() {
                match pass.iter_mut().find(|(l, _, _)| *l == label) {
                    Some(entry) => {
                        entry.1 += ms;
                        entry.2 += 1;
                    }
                    None => pass.push((label, ms, 1)),
                }
            }
            for (label, ms, n) in pass {
                match best.iter_mut().find(|(l, _, _)| *l == label) {
                    Some(entry) => entry.1 = entry.1.min(ms),
                    None => best.push((label, ms, n)),
                }
            }
        }
        calx_core::trace::enable(false);
        println!("  the parts of recalculating everything, at their quickest:");
        for (label, ms, n) in best {
            let times = if n > 1 {
                format!(" (x{n})")
            } else {
                String::new()
            };
            println!("    {:<44}{ms:>10.3} ms{times}", label);
        }
    }
    Ok(())
}

/// Times reading a workbook saved by any program.
fn read(path: &str, repeat: usize) -> Result<(), String> {
    let mut reading = Vec::new();
    let mut again = Vec::new();
    for _ in 0..repeat {
        let (out, ms) = timed(|| -> Result<Workbook, String> {
            let bytes = std::fs::read(path).map_err(|e| format!("{path}: {e}"))?;
            let loaded = calx_io::read_xlsx(&bytes).map_err(|e| format!("{path}: {e}"))?;
            Ok(loaded.workbook)
        });
        let mut wb = out?;
        reading.push(ms);
        again.push(timed(|| wb.recalc_all()).1);
    }
    println!("{path}; each time is the median of {repeat}");
    line("read the file and recalculate", median(&mut reading), "");
    line("of that, the recalculation", median(&mut again), "");
    Ok(())
}
