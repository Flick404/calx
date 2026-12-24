//! `calx-cli`: the Calx engine from the command line.

use std::collections::BTreeMap;
use std::path::Path;
use std::process::ExitCode;
use std::time::Instant;

use calx_core::functions::{self, Category};
use calx_core::{cell_name, col_name, parse_area, Expr, Value, Workbook};
use calx_io::CsvOptions;

const HELP: &str = "\
calx-cli: the Calx spreadsheet engine from the command line

USAGE
  calx-cli eval <formula>...             Evaluate formulas, e.g. calx-cli eval \"=PMT(5%/12,60,-10000)\"
  calx-cli show <file> [options]         Print part of a sheet as a table
        --sheet <name|number>            Which sheet (default: the first)
        --range <A1:F20>                 Which cells (default: the used part, up to 30 rows)
        --formulas                       Show formulas instead of values
  calx-cli convert <in> <out>            Convert between .xlsx and .csv (formulas are recalculated)
        --sheet <name|number>            Which sheet to write when the output is .csv
  calx-cli recalc <file> [-o <out>]      Recalculate every formula and save
  calx-cli verify <file>                 Recalculate an .xlsx and compare with the values stored in it
        --all                            List every difference, not just the first 25
  calx-cli functions [--markdown]        List the functions Calx implements
  calx-cli bench [rows]                  Time recalculation on a generated sheet (default 100000 rows)
  calx-cli --version

Files are read by extension: .xlsx, .xlsm, .csv, .tsv, .txt.";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.first().map(String::as_str) {
        None | Some("-h") | Some("--help") | Some("help") => {
            println!("{HELP}");
            Ok(())
        }
        Some("-V") | Some("--version") => {
            println!("calx-cli {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        Some("eval") => eval(&args[1..]),
        Some("show") => show(&args[1..]),
        Some("convert") => convert(&args[1..]),
        Some("recalc") => recalc(&args[1..]),
        Some("verify") => verify(&args[1..]),
        Some("functions") => list_functions(&args[1..]),
        Some("bench") => bench(&args[1..]),
        Some(other) => Err(format!("unknown command `{other}`; try calx-cli --help")),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("calx-cli: {message}");
            ExitCode::FAILURE
        }
    }
}

/// Splits arguments into positional ones and `--flag [value]` options.
fn split_args<'a>(
    args: &'a [String],
    with_value: &[&str],
) -> (Vec<&'a str>, BTreeMap<&'a str, &'a str>) {
    let mut positional = Vec::new();
    let mut options = BTreeMap::new();
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        if with_value.contains(&a) {
            options.insert(a, args.get(i + 1).map(String::as_str).unwrap_or(""));
            i += 2;
        } else if a.starts_with("--") {
            options.insert(a, "");
            i += 1;
        } else {
            positional.push(a);
            i += 1;
        }
    }
    (positional, options)
}

fn show_value(v: &Value) -> String {
    match v {
        Value::Empty => String::new(),
        Value::Number(n) => calx_core::numfmt::number_to_text(*n),
        Value::Text(s) => s.to_string(),
        Value::Bool(b) => if *b { "TRUE" } else { "FALSE" }.to_string(),
        Value::Error(e) => e.as_str().to_string(),
        Value::Array(a) => {
            let mut rows = Vec::new();
            for r in 0..a.rows() {
                rows.push(
                    a.row(r)
                        .iter()
                        .map(show_value)
                        .collect::<Vec<_>>()
                        .join(", "),
                );
            }
            format!("{{{}}}", rows.join("; "))
        }
    }
}

fn eval(args: &[String]) -> Result<(), String> {
    if args.is_empty() {
        return Err("eval needs at least one formula".into());
    }
    let wb = Workbook::new();
    for formula in args {
        match wb.evaluate(formula, 0) {
            Ok(v) => println!("{}", show_value(&v)),
            Err(e) => return Err(format!("{formula}: {e}")),
        }
    }
    Ok(())
}

fn open(path: &str) -> Result<calx_io::Loaded, String> {
    calx_io::load(Path::new(path)).map_err(|e| format!("cannot open {path}: {e}"))
}

fn pick_sheet(wb: &Workbook, spec: Option<&&str>) -> Result<usize, String> {
    match spec {
        None => Ok(0),
        Some(s) => {
            if let Some(i) = wb.sheet_index(s) {
                return Ok(i);
            }
            match s.parse::<usize>() {
                Ok(n) if n >= 1 && n <= wb.sheet_count() => Ok(n - 1),
                _ => Err(format!("there is no sheet `{s}`")),
            }
        }
    }
}

fn show(args: &[String]) -> Result<(), String> {
    let (pos, opts) = split_args(args, &["--sheet", "--range"]);
    let path = pos.first().ok_or("show needs a file")?;
    let loaded = open(path)?;
    let wb = &loaded.workbook;
    let si = pick_sheet(wb, opts.get("--sheet"))?;
    let sheet = wb.sheet(si);
    let (r1, c1, r2, c2) = match opts.get("--range") {
        Some(r) => parse_area(r).ok_or_else(|| format!("`{r}` is not a range"))?,
        None => {
            let (rows, cols) = sheet.used_size();
            (0, 0, rows.clamp(1, 30) - 1, cols.clamp(1, 12) - 1)
        }
    };
    let (rows, cols) = sheet.used_size();
    let (r2, c2) = (r2.min(rows.max(r1 + 1) - 1), c2.min(cols.max(c1 + 1) - 1));
    let formulas = opts.contains_key("--formulas");
    let cell_text = |r: u32, c: u32| {
        let text = if formulas {
            wb.formula_text(si, r, c)
                .unwrap_or_else(|| wb.display_text(si, r, c))
        } else {
            wb.display_text(si, r, c)
        };
        let text = text.replace('\n', " ");
        if text.chars().count() > 22 {
            format!("{}…", text.chars().take(21).collect::<String>())
        } else {
            text
        }
    };
    let widths: Vec<usize> = (c1..=c2)
        .map(|c| {
            (r1..=r2)
                .map(|r| cell_text(r, c).chars().count())
                .max()
                .unwrap_or(0)
                .max(col_name(c).len())
        })
        .collect();
    let gutter = (r2 + 1).to_string().len();
    println!("{} ({} × {} used)", sheet.name(), rows, cols);
    print!("{:gutter$} ", "");
    for (i, c) in (c1..=c2).enumerate() {
        print!(" {:^w$}", col_name(c), w = widths[i]);
    }
    println!();
    for r in r1..=r2 {
        print!("{:>gutter$} ", r + 1);
        for (i, c) in (c1..=c2).enumerate() {
            let text = cell_text(r, c);
            let numeric = !formulas && wb.value(si, r, c).is_number();
            if numeric {
                print!(" {:>w$}", text, w = widths[i]);
            } else {
                print!(" {:<w$}", text, w = widths[i]);
            }
        }
        println!();
    }
    for w in &loaded.warnings {
        eprintln!("note: {w}");
    }
    Ok(())
}

fn extension(path: &str) -> String {
    Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
}

fn convert(args: &[String]) -> Result<(), String> {
    let (pos, opts) = split_args(args, &["--sheet"]);
    let (input, output) = match pos.as_slice() {
        [i, o] => (*i, *o),
        _ => return Err("convert needs an input file and an output file".into()),
    };
    let loaded = open(input)?;
    let wb = &loaded.workbook;
    match extension(output).as_str() {
        "csv" | "tsv" | "txt" => {
            let si = pick_sheet(wb, opts.get("--sheet"))?;
            let delimiter = if extension(output) == "tsv" {
                Some(b'\t')
            } else {
                Some(b',')
            };
            let text = calx_io::write_csv(
                wb,
                si,
                &CsvOptions {
                    delimiter,
                    formulas: false,
                },
            );
            std::fs::write(output, text).map_err(|e| format!("cannot write {output}: {e}"))?;
        }
        _ => calx_io::save(wb, Path::new(output))
            .map_err(|e| format!("cannot write {output}: {e}"))?,
    }
    println!("wrote {output}");
    Ok(())
}

fn recalc(args: &[String]) -> Result<(), String> {
    let (pos, opts) = split_args(args, &["-o", "--output"]);
    let input = pos.first().ok_or("recalc needs a file")?;
    let output = opts
        .get("-o")
        .or(opts.get("--output"))
        .copied()
        .unwrap_or(input);
    let started = Instant::now();
    let mut loaded = open(input)?;
    let opened = started.elapsed();
    let started = Instant::now();
    loaded.workbook.recalc_all();
    let stats = loaded.workbook.stats();
    println!(
        "opened in {:.0} ms, recalculated {} formulas in {:.1} ms",
        opened.as_secs_f64() * 1e3,
        stats.dirty,
        started.elapsed().as_secs_f64() * 1e3
    );
    calx_io::save(&loaded.workbook, Path::new(output))
        .map_err(|e| format!("cannot write {output}: {e}"))?;
    println!("wrote {output}");
    Ok(())
}

fn close_enough(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => {
            x == y || (x - y).abs() <= 1e-9 * x.abs().max(y.abs()) || (x - y).abs() <= 1e-11
        }
        (Value::Text(s), Value::Empty) | (Value::Empty, Value::Text(s)) => s.is_empty(),
        (Value::Number(x), Value::Empty) | (Value::Empty, Value::Number(x)) => *x == 0.0,
        _ => a == b,
    }
}

fn unknown_functions(expr: &Expr, out: &mut BTreeMap<String, usize>) {
    expr.walk(&mut |e| {
        if let Expr::UnknownFunc(name, _) = e {
            *out.entry(name.to_string()).or_insert(0) += 1;
        }
    });
}

fn verify(args: &[String]) -> Result<(), String> {
    let (pos, opts) = split_args(args, &[]);
    let path = pos.first().ok_or("verify needs an .xlsx file")?;
    let loaded = open(path)?;
    let wb = &loaded.workbook;
    if loaded.cached.is_empty() {
        println!("{path}: the file stores no formula results to compare against.");
        return Ok(());
    }
    let mut differ: Vec<String> = Vec::new();
    let mut unknown: BTreeMap<String, usize> = BTreeMap::new();
    let mut volatile = 0usize;
    for cached in &loaded.cached {
        let cell = wb.cell(cached.sheet, cached.row, cached.col);
        let Some(formula) = cell.and_then(|c| c.formula.as_ref()) else {
            continue;
        };
        let ours = wb.value(cached.sheet, cached.row, cached.col);
        if close_enough(ours, &cached.value) {
            continue;
        }
        if formula.expr.is_volatile() {
            volatile += 1;
            continue;
        }
        unknown_functions(&formula.expr, &mut unknown);
        differ.push(format!(
            "  {}!{}  {}\n      calx: {}   file: {}",
            wb.sheet(cached.sheet).name(),
            cell_name(cached.row, cached.col),
            wb.formula_text(cached.sheet, cached.row, cached.col)
                .unwrap_or_default(),
            show_value(ours),
            show_value(&cached.value)
        ));
    }
    let total = loaded.cached.len();
    println!(
        "{path}: {} of {total} formula results match the values stored in the file",
        total - differ.len() - volatile
    );
    if volatile > 0 {
        println!("  {volatile} use NOW, RAND or similar and are expected to differ");
    }
    if !unknown.is_empty() {
        let names: Vec<String> = unknown.iter().map(|(n, k)| format!("{n} ×{k}")).collect();
        println!("  functions Calx does not implement: {}", names.join(", "));
    }
    let limit = if opts.contains_key("--all") {
        usize::MAX
    } else {
        25
    };
    for line in differ.iter().take(limit) {
        println!("{line}");
    }
    if differ.len() > limit {
        println!("  … and {} more (use --all)", differ.len() - limit);
    }
    for w in &loaded.warnings {
        eprintln!("note: {w}");
    }
    if differ.is_empty() {
        Ok(())
    } else {
        Err(format!("{} results differ", differ.len()))
    }
}

fn list_functions(args: &[String]) -> Result<(), String> {
    let all = functions::all();
    if args.iter().any(|a| a == "--markdown") {
        println!("# Functions\n");
        println!("Calx implements {} functions. This page is generated by `calx-cli functions --markdown`.\n", all.len());
        for cat in Category::ALL {
            let group: Vec<_> = all.iter().filter(|f| f.category == cat).collect();
            if group.is_empty() {
                continue;
            }
            println!("## {} ({})\n", cat.label(), group.len());
            println!("| Function | What it does |");
            println!("| --- | --- |");
            for f in group {
                println!("| `{}` | {} |", f.signature.replace('|', "\\|"), f.summary);
            }
            println!();
        }
        return Ok(());
    }
    for cat in Category::ALL {
        let group: Vec<_> = all.iter().filter(|f| f.category == cat).collect();
        if group.is_empty() {
            continue;
        }
        println!("{} ({})", cat.label(), group.len());
        for f in group {
            println!("  {:<34} {}", f.name, f.summary);
        }
        println!();
    }
    println!("{} functions", all.len());
    Ok(())
}

/// Builds a sheet with `rows` rows of three inputs and four formulas, then
/// times a full recalculation and a single-cell edit.
fn bench(args: &[String]) -> Result<(), String> {
    let rows: u32 = match args.first() {
        Some(a) => a.parse().map_err(|_| format!("`{a}` is not a row count"))?,
        None => 100_000,
    };
    let mut wb = Workbook::new();
    wb.set_recording(false);
    let started = Instant::now();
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
        wb.set_formula(0, r, 3, &format!("A{n}*B{n}"))
            .map_err(|e| e.to_string())?;
        wb.set_formula(0, r, 4, &format!("IF(D{n}>100,D{n}*0.9,D{n})"))
            .map_err(|e| e.to_string())?;
        wb.set_formula(0, r, 5, &format!("ROUND(E{n}/A{n},2)&\" \"&C{n}"))
            .map_err(|e| e.to_string())?;
        let above = if r == 0 {
            "0".to_string()
        } else {
            format!("G{r}")
        };
        wb.set_formula(0, r, 6, &format!("{above}+E{n}"))
            .map_err(|e| e.to_string())?;
    }
    wb.set_formula(0, 0, 8, &format!("SUM(E1:E{rows})"))
        .map_err(|e| e.to_string())?;
    wb.set_formula(0, 1, 8, &format!("SUMIF(C1:C{rows},\"north\",E1:E{rows})"))
        .map_err(|e| e.to_string())?;
    wb.set_formula(0, 2, 8, &format!("AVERAGE(D1:D{rows})"))
        .map_err(|e| e.to_string())?;
    let built = started.elapsed();
    let formulas = rows as usize * 4 + 3;

    let started = Instant::now();
    wb.recalc();
    let full = started.elapsed();

    // Change one input near the top: its row, the running total below it and the summaries.
    wb.set_value(0, 10, 0, Value::Number(1234.0));
    let started = Instant::now();
    wb.recalc();
    let edit_top = started.elapsed();
    let dirty_top = wb.stats().dirty;

    // Change one input near the bottom: only a handful of cells depend on it.
    wb.set_value(0, rows.saturating_sub(5), 1, Value::Number(7.0));
    let started = Instant::now();
    wb.recalc();
    let edit_bottom = started.elapsed();
    let dirty_bottom = wb.stats().dirty;

    let started = Instant::now();
    let bytes = calx_io::write_xlsx(&wb).map_err(|e| e.to_string())?;
    let saved = started.elapsed();
    let started = Instant::now();
    let reloaded = calx_io::read_xlsx(&bytes).map_err(|e| e.to_string())?;
    let loaded = started.elapsed();

    let ms = |d: std::time::Duration| d.as_secs_f64() * 1e3;
    println!("{rows} rows, {formulas} formulas");
    println!("  build the sheet            {:>9.1} ms", ms(built));
    println!(
        "  full recalculation         {:>9.1} ms   ({:.1} million formulas per second)",
        ms(full),
        formulas as f64 / full.as_secs_f64() / 1e6
    );
    println!(
        "  edit near the top          {:>9.1} ms   ({dirty_top} formulas recalculated)",
        ms(edit_top)
    );
    println!(
        "  edit near the bottom       {:>9.3} ms   ({dirty_bottom} formulas recalculated)",
        ms(edit_bottom)
    );
    println!(
        "  write .xlsx                {:>9.1} ms   ({:.1} MB)",
        ms(saved),
        bytes.len() as f64 / 1e6
    );
    println!("  read .xlsx and recalculate {:>9.1} ms", ms(loaded));
    let _ = reloaded;
    Ok(())
}
