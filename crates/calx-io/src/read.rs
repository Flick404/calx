//! Reading .xlsx files.
//!
//! Nothing in a file is trusted: missing or malformed pieces are skipped,
//! with a warning where the user would want to know.

use std::collections::{BTreeSet, HashMap};
use std::io::{Cursor, Read};

use calx_core::date::ymd_to_serial;
use calx_core::{
    cell_name, parse_cell, Content, ErrorKind, Expr, Style, StyleId, Value, Workbook, MAX_COLS,
    MAX_ROWS,
};
use quick_xml::events::{BytesStart, Event};
use zip::ZipArchive;

use crate::formula::import;
use crate::styles::{read_styles, Palette};
use crate::xml::{self, attr, unescape, Node};
use crate::{CachedValue, Error, Loaded};

/// The largest size a single part may unpack to.
const MAX_PART: u64 = 1 << 30;
/// How many warnings are listed one by one.
const MAX_WARNINGS: usize = 50;

/// `(r1, c1, r2, c2)`
type Block = (u32, u32, u32, u32);

/// The parts of the zip archive, found regardless of case.
struct Package<'a> {
    zip: ZipArchive<Cursor<&'a [u8]>>,
    names: HashMap<String, usize>,
}

fn part_key(name: &str) -> String {
    name.replace('\\', "/")
        .trim_start_matches('/')
        .to_ascii_lowercase()
}

impl<'a> Package<'a> {
    fn open(bytes: &'a [u8]) -> Result<Package<'a>, Error> {
        if bytes.starts_with(&[0xD0, 0xCF, 0x11, 0xE0]) {
            return Err(Error::Format(
                "The file is an old .xls workbook or is protected with a password; Calx cannot open either.".into(),
            ));
        }
        let zip = ZipArchive::new(Cursor::new(bytes)).map_err(|e| Error::Zip(e.to_string()))?;
        let mut names = HashMap::new();
        for i in 0..zip.len() {
            if let Some(Ok(name)) = zip.name_for_index(i) {
                names.entry(part_key(&name)).or_insert(i);
            }
        }
        Ok(Package { zip, names })
    }

    fn has(&self, name: &str) -> bool {
        self.names.contains_key(&part_key(name))
    }

    /// The text of a part, or `None` if there is no such part.
    fn text(&mut self, name: &str) -> Result<Option<String>, Error> {
        let Some(&i) = self.names.get(&part_key(name)) else {
            return Ok(None);
        };
        let file = self
            .zip
            .by_index(i)
            .map_err(|e| Error::Zip(format!("{name}: {e}")))?;
        let mut bytes = Vec::new();
        file.take(MAX_PART + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| Error::Zip(format!("{name}: {e}")))?;
        if bytes.len() as u64 > MAX_PART {
            return Err(Error::Format(format!(
                "The part {name} is too large to open."
            )));
        }
        Ok(Some(xml::decode(&bytes)))
    }

    fn tree(&mut self, name: &str) -> Result<Option<Node>, Error> {
        self.text(name)?
            .map(|t| xml::parse_tree(&t, name))
            .transpose()
    }
}

struct Relationship {
    id: String,
    /// The last word of the type, e.g. `worksheet`.
    kind: String,
    target: String,
}

/// Turns a relationship target into a full part name.
fn resolve_target(source: &str, target: &str) -> String {
    let base = source.rsplit_once('/').map_or("", |(dir, _)| dir);
    let full = if target.starts_with('/') {
        target.to_string()
    } else {
        format!("{base}/{target}")
    };
    let mut parts: Vec<&str> = Vec::new();
    for p in full.split('/') {
        match p {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            p => parts.push(p),
        }
    }
    parts.join("/")
}

/// The relationships of a part; none if the list is missing.
fn relationships(pkg: &mut Package, source: &str) -> Result<Vec<Relationship>, Error> {
    let (dir, file) = source.rsplit_once('/').unwrap_or(("", source));
    let Some(root) = pkg.tree(&format!("{dir}/_rels/{file}.rels"))? else {
        return Ok(Vec::new());
    };
    Ok(root
        .children("Relationship")
        .filter(|r| r.attr("TargetMode") != Some("External"))
        .filter_map(|r| {
            Some(Relationship {
                id: r.attr("Id")?.to_string(),
                kind: r.attr("Type")?.rsplit('/').next()?.to_string(),
                target: resolve_target(source, r.attr("Target")?),
            })
        })
        .collect())
}

/// Warnings, cut short when a file has very many of the same.
#[derive(Default)]
struct Warnings {
    list: Vec<String>,
    more: usize,
}

impl Warnings {
    fn push(&mut self, w: impl Into<String>) {
        if self.list.len() < MAX_WARNINGS {
            self.list.push(w.into());
        } else {
            self.more += 1;
        }
    }

    fn finish(mut self) -> Vec<String> {
        if self.more > 0 {
            self.list.push(format!("... and {} more.", self.more));
        }
        self.list
    }
}

/// Reads an .xlsx or .xlsm file and recalculates it.
pub fn read_xlsx(bytes: &[u8]) -> Result<Loaded, Error> {
    let mut pkg = Package::open(bytes)?;
    let mut warnings = Warnings::default();

    let book_part = relationships(&mut pkg, "")?
        .into_iter()
        .find(|r| r.kind == "officeDocument")
        .map_or("xl/workbook.xml".to_string(), |r| r.target);
    if book_part.ends_with(".bin") {
        return Err(Error::Format(
            "The file is a binary .xlsb workbook, which Calx cannot open.".into(),
        ));
    }
    let book = pkg
        .tree(&book_part)?
        .filter(|b| b.name == "workbook")
        .ok_or_else(|| Error::Format("The file is not an Excel workbook.".into()))?;
    let rels = relationships(&mut pkg, &book_part)?;
    let part_of = |kind: &str, usual: &str| {
        rels.iter()
            .find(|r| r.kind == kind)
            .map_or_else(|| resolve_target(&book_part, usual), |r| r.target.clone())
    };

    if book
        .child("workbookPr")
        .is_some_and(|p| is_true(p.attr("date1904")))
    {
        warnings.push("The workbook counts dates from 1904; its dates will show four years and a day too early.");
    }
    if rels.iter().any(|r| r.kind == "vbaProject") {
        warnings.push("The workbook contains macros, which Calx does not keep.");
    }

    let strings = match pkg.text(&part_of("sharedStrings", "sharedStrings.xml"))? {
        Some(t) => read_strings(&t)?,
        None => Vec::new(),
    };
    // Formatting is not worth refusing a file over.
    let mut optional = |part: String| {
        pkg.tree(&part).unwrap_or_else(|e| {
            warnings.push(format!("Some formatting was lost. {e}"));
            None
        })
    };
    let theme = optional(part_of("theme", "theme/theme1.xml"));
    let styles = optional(part_of("styles", "styles.xml")).map_or(Vec::new(), |s| {
        read_styles(&s, Palette::new(theme.as_ref()))
    });

    let mut wb = Workbook::empty();
    wb.set_recording(false);
    let xfs: Vec<StyleId> = styles.into_iter().map(|s| wb.intern_style(s)).collect();

    // All sheets first: a formula may point at a later one.
    let mut dropped: BTreeSet<&'static str> = BTreeSet::new();
    let mut parts: Vec<String> = Vec::new();
    // Position in the file -> position in the workbook.
    let mut positions: Vec<Option<usize>> = Vec::new();
    for s in book.list("sheets", "sheet") {
        let name = unescape(s.attr("name").unwrap_or(""));
        // Both `sheetId` and `r:id` exist; without prefixes the latter is `id`.
        let rel = s.attr("id").and_then(|id| rels.iter().find(|r| r.id == id));
        let Some(rel) = rel.filter(|r| r.kind == "worksheet" && pkg.has(&r.target)) else {
            warnings.push(format!(
                "\"{name}\" is not a sheet of cells and was left out."
            ));
            positions.push(None);
            continue;
        };
        let index = match wb.add_sheet(&name) {
            Ok(i) => i,
            Err(why) => {
                let other = wb.unique_sheet_name();
                warnings.push(format!(
                    "The sheet \"{name}\" was renamed to \"{other}\". {why}"
                ));
                wb.add_sheet(&other).map_err(Error::Format)?
            }
        };
        if matches!(s.attr("state"), Some("hidden" | "veryHidden")) {
            dropped.insert("hidden sheets (now visible)");
        }
        positions.push(Some(index));
        parts.push(rel.target.clone());
    }
    if parts.is_empty() {
        return Err(Error::Format("The workbook has no sheets of cells.".into()));
    }

    // Names before cells, so that formulas find what they refer to.
    for scoped in [false, true] {
        for n in book.list("definedNames", "definedName") {
            if n.attr("localSheetId").is_some() == scoped {
                read_name(&mut wb, n, &positions, &mut warnings);
            }
        }
    }

    let mut cached = Vec::new();
    for (sheet, part) in parts.iter().enumerate() {
        let text = pkg.text(part)?.unwrap_or_default();
        let ctx = Context {
            strings: &strings,
            xfs: &xfs,
        };
        SheetReader {
            wb: &mut wb,
            ctx,
            sheet,
            warnings: &mut warnings,
            cached: &mut cached,
            dropped: &mut dropped,
            shared: HashMap::new(),
            followers: Vec::new(),
            arrays: Vec::new(),
        }
        .read(&text, part)?;
    }
    if !dropped.is_empty() {
        let list: Vec<&str> = dropped.into_iter().collect();
        warnings.push(format!("Calx does not keep: {}.", list.join(", ")));
    }

    wb.recalc_all();
    wb.set_recording(true);
    wb.clear_history();
    Ok(Loaded {
        workbook: wb,
        warnings: warnings.finish(),
        cached,
    })
}

fn is_true(v: Option<&str>) -> bool {
    matches!(v, Some("1" | "true" | "on"))
}

fn read_name(wb: &mut Workbook, n: &Node, positions: &[Option<usize>], warnings: &mut Warnings) {
    let Some(name) = n.attr("name").map(unescape) else {
        return;
    };
    if name.to_ascii_lowercase().starts_with("_xlnm.")
        || is_true(n.attr("function"))
        || is_true(n.attr("vbProcedure"))
    {
        return;
    }
    if let Some(local) = n.num::<usize>("localSheetId") {
        let sheet = positions
            .get(local)
            .copied()
            .flatten()
            .map_or("a missing sheet", |i| wb.sheet(i).name());
        if wb.defined_name(&name).is_some() {
            warnings.push(format!("The name \"{name}\" of {sheet} was left out; the workbook has another of that name."));
            return;
        }
        warnings.push(format!(
            "The name \"{name}\" belonged to {sheet} only; it now applies to the whole workbook."
        ));
    }
    let formula = unescape(n.text.trim());
    let result = match wb.define_name(&name, &formula) {
        Ok(()) => {
            // Again with file-only notation translated, if there is any.
            if let Some(e) = wb
                .defined_name(&name)
                .cloned()
                .filter(|_| formula.contains("ANCHORARRAY"))
            {
                wb.set_name_expr(&name, import(e));
            }
            return;
        }
        Err(e) => e,
    };
    warnings.push(format!(
        "The name \"{name}\" ({formula}) was left out. {}",
        result.message
    ));
}

/// The shared string table.
fn read_strings(text: &str) -> Result<Vec<Value>, Error> {
    let part = "sharedStrings.xml";
    let mut r = xml::reader(text);
    let mut out = Vec::new();
    let mut current = String::new();
    let (mut in_t, mut phonetic) = (false, false);
    loop {
        match r.read_event().map_err(|e| xml::error(part, e))? {
            Event::Start(e) => match e.local_name().as_ref() {
                "si" => current.clear(),
                "rPh" => phonetic = true,
                "t" => in_t = !phonetic,
                _ => {}
            },
            Event::End(e) => match e.local_name().as_ref() {
                "si" => out.push(Value::text(unescape(&current))),
                "rPh" => phonetic = false,
                "t" => in_t = false,
                _ => {}
            },
            Event::Text(t) if in_t => current.push_str(&t.xml10_content()),
            Event::CData(t) if in_t => current.push_str(&t.xml10_content()),
            Event::GeneralRef(t) if in_t => xml::push_entity(&t, &mut current),
            Event::Eof => return Ok(out),
            _ => {}
        }
    }
}

/// `B2:C5` or `B2` as a block within the sheet.
fn parse_block(s: &str) -> Option<Block> {
    let (a, b) = s.split_once(':').unwrap_or((s, s));
    let ((r1, c1), (r2, c2)) = (parse_cell(a)?, parse_cell(b)?);
    Some((r1.min(r2), c1.min(c2), r1.max(r2), c1.max(c2)))
}

/// An ISO 8601 date, time or both as a serial number, with a format to show it.
fn parse_iso(s: &str) -> Option<(f64, &'static str)> {
    let s = s.trim().trim_end_matches('Z');
    let (date, time) = match s.split_once('T') {
        Some((d, t)) => (Some(d), Some(t)),
        None if s.contains(':') => (None, Some(s)),
        None => (Some(s), None),
    };
    let mut serial = 0.0;
    if let Some(d) = date {
        let mut it = d.splitn(3, '-').map(|p| p.parse::<u16>().ok());
        let (y, m, d) = (it.next()??, it.next()??, it.next()??);
        if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
            return None;
        }
        serial = ymd_to_serial(y.into(), m.into(), d.into())?;
    }
    if let Some(t) = time {
        let mut factor = 1.0 / 24.0;
        for p in t.splitn(3, ':') {
            serial += p.parse::<f64>().ok().filter(|v| (0.0..100.0).contains(v))? * factor;
            factor /= 60.0;
        }
    }
    let format = match (date, time) {
        (Some(_), None) => "yyyy-mm-dd",
        (None, _) => "hh:mm:ss",
        _ => "yyyy-mm-dd hh:mm:ss",
    };
    Some((serial, format))
}

#[derive(Clone, Copy)]
struct Context<'a> {
    strings: &'a [Value],
    xfs: &'a [StyleId],
}

/// The `<f>` element of a cell.
#[derive(Default)]
struct RawFormula {
    text: String,
    kind: String,
    area: Option<Block>,
    shared: Option<u32>,
}

/// A `<c>` element as it was read.
#[derive(Default)]
struct RawCell {
    row: u32,
    col: u32,
    kind: String,
    style: usize,
    value: Option<String>,
    inline: Option<String>,
    formula: Option<RawFormula>,
}

/// Which element text currently belongs to.
#[derive(Clone, Copy, PartialEq)]
enum Target {
    None,
    Value,
    Formula,
    Inline,
}

/// The first cell of a shared formula; the formula is `None` if it did not parse.
struct Master {
    expr: Option<Expr>,
    row: u32,
    col: u32,
}

struct SheetReader<'a> {
    wb: &'a mut Workbook,
    ctx: Context<'a>,
    sheet: usize,
    warnings: &'a mut Warnings,
    cached: &'a mut Vec<CachedValue>,
    dropped: &'a mut BTreeSet<&'static str>,
    shared: HashMap<u32, Master>,
    /// Cells that take their formula from a master: row, column, group, stored value.
    followers: Vec<(u32, u32, u32, Option<Value>)>,
    /// Array formula blocks that may still reach further cells.
    arrays: Vec<Block>,
}

impl SheetReader<'_> {
    fn read(mut self, text: &str, part: &str) -> Result<(), Error> {
        let mut r = xml::reader(text);
        let mut row = 0u32;
        let mut col = 0u32;
        let mut cell: Option<RawCell> = None;
        let mut target = Target::None;
        let (mut in_data, mut in_views, mut views_seen, mut phonetic) = (false, false, 0, false);
        let mut complete = false;
        loop {
            match r.read_event().map_err(|e| xml::error(part, e))? {
                Event::Start(e) => match e.local_name().as_ref() {
                    "sheetData" => in_data = true,
                    "row" if in_data => {
                        row = attr(&e, "r")
                            .and_then(|v| v.parse::<u32>().ok())
                            .map_or(row + 1, |n| n.max(1));
                        col = 0;
                        self.arrays.retain(|a| a.2 + 1 >= row);
                        self.read_row(&e, row - 1);
                    }
                    "c" if in_data => {
                        let at = attr(&e, "r").and_then(|v| parse_cell(&v));
                        let (r, c) = at.unwrap_or((row.max(1) - 1, col));
                        col = c + 1;
                        cell = Some(RawCell {
                            row: r,
                            col: c,
                            kind: attr(&e, "t").unwrap_or_default(),
                            style: attr(&e, "s").and_then(|v| v.parse().ok()).unwrap_or(0),
                            ..RawCell::default()
                        });
                    }
                    "v" => {
                        if let Some(c) = &mut cell {
                            c.value = Some(String::new());
                            target = Target::Value;
                        }
                    }
                    "f" => {
                        if let Some(c) = &mut cell {
                            c.formula = Some(RawFormula {
                                text: String::new(),
                                kind: attr(&e, "t").unwrap_or_default(),
                                area: attr(&e, "ref").and_then(|v| parse_block(&v)),
                                shared: attr(&e, "si").and_then(|v| v.parse().ok()),
                            });
                            target = Target::Formula;
                        }
                    }
                    "rPh" => phonetic = true,
                    "t" if !phonetic => {
                        if let Some(c) = &mut cell {
                            c.inline.get_or_insert_with(String::new);
                            target = Target::Inline;
                        }
                    }
                    "sheetViews" => in_views = true,
                    "sheetView" if in_views => {
                        views_seen += 1;
                        if views_seen == 1
                            && matches!(attr(&e, "showGridLines").as_deref(), Some("0" | "false"))
                        {
                            self.wb.sheet_mut(self.sheet).show_gridlines = false;
                        }
                    }
                    "pane" if in_views && views_seen == 1 => self.read_pane(&e),
                    "col" if !in_data => self.read_col(&e),
                    "mergeCell" => {
                        if let Some(m) = attr(&e, "ref").and_then(|v| parse_block(&v)) {
                            if (m.0, m.1) != (m.2, m.3) {
                                self.wb.sheet_mut(self.sheet).merges.push(m);
                            }
                        }
                    }
                    "conditionalFormatting" => self.drop("conditional formatting"),
                    "dataValidation" => self.drop("data validation"),
                    "autoFilter" => self.drop("filters"),
                    "drawing" => self.drop("charts and images"),
                    "legacyDrawing" => self.drop("comments"),
                    "tablePart" => self.drop("table definitions"),
                    "hyperlink" => self.drop("links"),
                    _ => {}
                },
                Event::End(e) => match e.local_name().as_ref() {
                    "c" => {
                        if let Some(c) = cell.take() {
                            self.place(c);
                        }
                        target = Target::None;
                    }
                    "v" | "f" | "t" => target = Target::None,
                    "rPh" => phonetic = false,
                    "sheetData" => in_data = false,
                    "sheetViews" => in_views = false,
                    "worksheet" => complete = true,
                    _ => {}
                },
                Event::Text(t) if target != Target::None => {
                    add_text(&mut cell, target, &t.xml10_content())
                }
                Event::CData(t) if target != Target::None => {
                    add_text(&mut cell, target, &t.xml10_content())
                }
                Event::GeneralRef(t) if target != Target::None => {
                    let mut s = String::new();
                    xml::push_entity(&t, &mut s);
                    add_text(&mut cell, target, &s);
                }
                Event::Eof => break,
                _ => {}
            }
        }
        if !complete {
            return Err(Error::Xml(format!("{part}: the part ends too early")));
        }
        self.place_followers();
        Ok(())
    }

    fn drop(&mut self, what: &'static str) {
        self.dropped.insert(what);
    }

    fn read_pane(&mut self, e: &BytesStart<'_>) {
        if !matches!(attr(e, "state").as_deref(), Some("frozen" | "frozenSplit")) {
            return;
        }
        let split = |name| {
            attr(e, name)
                .and_then(|v| v.parse::<f64>().ok())
                .unwrap_or(0.0)
                .max(0.0) as u32
        };
        let s = self.wb.sheet_mut(self.sheet);
        s.frozen_cols = split("xSplit").min(MAX_COLS - 1);
        s.frozen_rows = split("ySplit").min(MAX_ROWS - 1);
    }

    fn read_col(&mut self, e: &BytesStart<'_>) {
        if is_true(attr(e, "hidden").as_deref()) {
            self.drop("hidden columns (now visible)");
        }
        let num = |name| attr(e, name).and_then(|v| v.parse::<u32>().ok());
        let width = attr(e, "width")
            .and_then(|v| v.parse::<f64>().ok())
            .filter(|w| w.is_finite() && *w > 0.0);
        let (Some(min), Some(max), Some(w)) = (num("min"), num("max"), width) else {
            return;
        };
        let px = (w * 7.0 + 5.0).round() as f32;
        let s = self.wb.sheet_mut(self.sheet);
        for c in min.max(1)..=max.min(MAX_COLS) {
            s.col_widths.insert(c - 1, px);
        }
    }

    fn read_row(&mut self, e: &BytesStart<'_>, row: u32) {
        if is_true(attr(e, "hidden").as_deref()) {
            self.drop("hidden rows (now visible)");
        }
        let height = attr(e, "ht")
            .and_then(|v| v.parse::<f64>().ok())
            .filter(|h| h.is_finite() && *h > 0.0);
        if let (Some(pt), true) = (height, row < MAX_ROWS) {
            self.wb
                .sheet_mut(self.sheet)
                .row_heights
                .insert(row, (pt * 96.0 / 72.0) as f32);
        }
    }

    fn cell_label(&self, row: u32, col: u32) -> String {
        format!(
            "{}!{}",
            self.wb.sheet(self.sheet).name(),
            cell_name(row, col)
        )
    }

    /// The value a cell stores, and the number format an ISO date implies.
    fn value_of(&mut self, c: &RawCell) -> (Option<Value>, Option<&'static str>) {
        if c.kind == "inlineStr" {
            return (c.inline.as_ref().map(|t| Value::text(unescape(t))), None);
        }
        let Some(raw) = c.value.as_deref() else {
            return (None, None);
        };
        let v = raw.trim();
        let value = match c.kind.as_str() {
            "str" => Some(Value::text(unescape(raw))),
            // Programs that cannot calculate leave the element empty.
            _ if v.is_empty() => return (None, None),
            "s" => v
                .parse::<usize>()
                .ok()
                .and_then(|i| self.ctx.strings.get(i).cloned()),
            "b" => Some(Value::Bool(v == "1" || v.eq_ignore_ascii_case("true"))),
            "e" => Some(Value::Error(ErrorKind::parse(v).unwrap_or(
                if v.starts_with("#GETTING") {
                    ErrorKind::NA
                } else {
                    ErrorKind::Value
                },
            ))),
            "d" => match parse_iso(v) {
                Some((n, format)) => return (Some(Value::Number(n)), Some(format)),
                None => Some(Value::text(raw)),
            },
            _ => v
                .parse::<f64>()
                .ok()
                .filter(|n| n.is_finite())
                .map(Value::Number),
        };
        if value.is_none() {
            let at = self.cell_label(c.row, c.col);
            self.warnings.push(format!(
                "{at}: the stored value \"{v}\" makes no sense and was left out."
            ));
        }
        (value, None)
    }

    fn place(&mut self, mut c: RawCell) {
        let (row, col) = (c.row, c.col);
        if row >= MAX_ROWS || col >= MAX_COLS {
            return;
        }
        let (value, iso_format) = self.value_of(&c);
        match c.formula.take() {
            Some(f) => self.place_formula(row, col, f, value),
            None => {
                // The array formula fills these cells itself; a stored value would be in its way.
                let filled = self
                    .arrays
                    .iter()
                    .any(|a| row >= a.0 && row <= a.2 && col >= a.1 && col <= a.3);
                if let (Some(v), false) = (value, filled) {
                    self.wb.set_value(self.sheet, row, col, v);
                }
            }
        }
        let mut style = self.ctx.xfs.get(c.style).copied().unwrap_or(0);
        if let Some(format) = iso_format {
            let s: Style = self.wb.styles().get(style).clone();
            if s.is_general() {
                style = self.wb.intern_style(s.with_format(format));
            }
        }
        if style != 0 {
            self.wb.set_style_id(self.sheet, row, col, style);
        }
    }

    fn cache(&mut self, row: u32, col: u32, value: Option<Value>) {
        if let Some(value) = value {
            self.cached.push(CachedValue {
                sheet: self.sheet,
                row,
                col,
                value,
            });
        }
    }

    fn place_formula(&mut self, row: u32, col: u32, f: RawFormula, value: Option<Value>) {
        let text = unescape(f.text.trim());
        if f.kind == "dataTable" {
            let at = self.cell_label(row, col);
            self.warnings.push(format!(
                "{at}: a what-if data table was replaced by its values."
            ));
            if let Some(v) = value {
                self.wb.set_value(self.sheet, row, col, v);
            }
            return;
        }
        if text.is_empty() {
            match (f.kind.as_str(), f.shared) {
                ("shared", Some(si)) => self.followers.push((row, col, si, value)),
                _ => {
                    if let Some(v) = value {
                        self.wb.set_value(self.sheet, row, col, v);
                    }
                }
            }
            return;
        }
        let expr = self.set_formula(row, col, &text);
        match (f.kind.as_str(), f.area) {
            ("array", Some(a)) if (a.0, a.1) != (a.2, a.3) => self.arrays.push(a),
            ("shared", area) => {
                if let Some(si) = f
                    .shared
                    .filter(|si| area.is_some() || !self.shared.contains_key(si))
                {
                    // Earlier followers belong to the group this one replaces.
                    if self.shared.contains_key(&si) {
                        self.place_followers();
                    }
                    self.shared.insert(si, Master { expr, row, col });
                }
            }
            _ => {}
        }
        self.cache(row, col, value);
    }

    /// Stores a formula. Text that does not parse is kept as it is, with a warning.
    fn set_formula(&mut self, row: u32, col: u32, text: &str) -> Option<Expr> {
        match self.wb.parse(text) {
            Ok(e) => {
                let e = import(e);
                self.wb
                    .set_content(self.sheet, row, col, Content::Formula(e.clone()));
                Some(e)
            }
            Err(e) => {
                self.wb.set_formula_lenient(self.sheet, row, col, text);
                let at = self.cell_label(row, col);
                self.warnings.push(format!(
                    "{at}: the formula ={text} was not understood. {}",
                    e.message
                ));
                None
            }
        }
    }

    fn place_followers(&mut self) {
        for (row, col, si, value) in std::mem::take(&mut self.followers) {
            let expr = self.shared.get(&si).and_then(|m| {
                let e = m.expr.as_ref()?;
                Some(e.shifted(row as i64 - m.row as i64, col as i64 - m.col as i64))
            });
            match expr {
                Some(e) => {
                    self.wb
                        .set_content(self.sheet, row, col, Content::Formula(e));
                    self.cache(row, col, value);
                }
                None => {
                    let at = self.cell_label(row, col);
                    self.warnings.push(format!(
                        "{at}: the shared formula was not understood; its value was kept."
                    ));
                    if let Some(v) = value {
                        self.wb.set_value(self.sheet, row, col, v);
                    }
                }
            }
        }
    }
}

fn add_text(cell: &mut Option<RawCell>, target: Target, s: &str) {
    let Some(c) = cell else {
        return;
    };
    let slot = match target {
        Target::None => None,
        Target::Value => c.value.as_mut(),
        Target::Formula => c.formula.as_mut().map(|f| &mut f.text),
        Target::Inline => c.inline.as_mut(),
    };
    if let Some(slot) = slot {
        slot.push_str(s);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn targets() {
        assert_eq!(
            resolve_target("xl/workbook.xml", "worksheets/sheet1.xml"),
            "xl/worksheets/sheet1.xml"
        );
        assert_eq!(
            resolve_target("xl/workbook.xml", "/xl/worksheets/sheet1.xml"),
            "xl/worksheets/sheet1.xml"
        );
        assert_eq!(
            resolve_target("xl/workbook.xml", "../other/./a.xml"),
            "other/a.xml"
        );
        assert_eq!(resolve_target("", "xl/workbook.xml"), "xl/workbook.xml");
    }

    #[test]
    fn iso_dates() {
        assert_eq!(parse_iso("2024-01-31"), Some((45322.0, "yyyy-mm-dd")));
        assert_eq!(
            parse_iso("2024-01-31T12:00:00Z"),
            Some((45322.5, "yyyy-mm-dd hh:mm:ss"))
        );
        assert_eq!(parse_iso("06:00:00.000"), Some((0.25, "hh:mm:ss")));
        for bad in ["", "x", "2024-01", "2024-01-01Tx", "-1-1-1", "::"] {
            assert_eq!(parse_iso(bad), None, "{bad}");
        }
    }
}
