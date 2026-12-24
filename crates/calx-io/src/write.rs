//! Writing .xlsx files.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt::Write as _;
use std::hash::Hash;
use std::io::{Cursor, Write as _};
use std::sync::Arc;

use calx_core::numfmt::builtin_id;
use calx_core::{
    area_name, cell_name, Border, BorderKind, Borders, Cell, ErrorKind, HAlign, Rgb, Sheet, Style,
    StyleId, VAlign, Value, Workbook, DEFAULT_COL_WIDTH, DEFAULT_ROW_HEIGHT,
};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, DateTime, System, ZipWriter};

use crate::formula::{export, needs_array};
use crate::xml::{attribute, text};
use crate::Error;

const HEADER: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n";
const MAIN_NS: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
const DOC_REL: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const PACKAGE_REL: &str = "http://schemas.openxmlformats.org/package/2006/relationships";

/// A list of distinct items that remembers the order they came in.
struct Pool<T> {
    items: Vec<T>,
    index: HashMap<T, usize>,
}

impl<T: Clone + Eq + Hash> Pool<T> {
    fn new(first: impl IntoIterator<Item = T>) -> Pool<T> {
        let mut p = Pool {
            items: Vec::new(),
            index: HashMap::new(),
        };
        for x in first {
            p.add(x);
        }
        p
    }

    fn add(&mut self, item: T) -> usize {
        if let Some(&i) = self.index.get(&item) {
            return i;
        }
        self.items.push(item.clone());
        self.index.insert(item, self.items.len() - 1);
        self.items.len() - 1
    }
}

/// Saves a workbook as an .xlsx file. The same workbook always gives the
/// same bytes. Formula results are written as they stand, so recalculate first.
pub fn write_xlsx(wb: &Workbook) -> Result<Vec<u8>, Error> {
    if wb.sheet_count() == 0 {
        return Err(Error::Format(
            "A workbook without sheets cannot be saved.".into(),
        ));
    }
    let used: BTreeSet<StyleId> = wb
        .sheets()
        .iter()
        .flat_map(|s| s.cells().map(|(_, _, c)| c.style))
        .collect();
    let (styles, xfs) = styles_part(wb, &used);
    let mut strings: Pool<Arc<str>> = Pool::new([]);
    let mut string_uses = 0usize;
    let sheets: Vec<String> = wb
        .sheets()
        .iter()
        .enumerate()
        .map(|(i, s)| sheet_part(wb, i, s, &xfs, &mut strings, &mut string_uses))
        .collect();

    let mut types = format!(
        "{HEADER}<Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\">\
         <Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/>\
         <Default Extension=\"xml\" ContentType=\"application/xml\"/>"
    );
    let mut part = |name: &str, kind: &str| {
        let _ = write!(
            types,
            "<Override PartName=\"/xl/{name}.xml\" \
             ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.{kind}+xml\"/>"
        );
    };
    part("workbook", "sheet.main");
    for i in 1..=sheets.len() {
        part(&format!("worksheets/sheet{i}"), "worksheet");
    }
    part("styles", "styles");
    part("sharedStrings", "sharedStrings");
    types.push_str("</Types>");

    let root_rels = format!(
        "{HEADER}<Relationships xmlns=\"{PACKAGE_REL}\">\
         <Relationship Id=\"rId1\" Type=\"{DOC_REL}/officeDocument\" Target=\"xl/workbook.xml\"/></Relationships>"
    );

    let mut book_rels = format!("{HEADER}<Relationships xmlns=\"{PACKAGE_REL}\">");
    let n = sheets.len();
    let targets = (1..=n)
        .map(|i| ("worksheet", format!("worksheets/sheet{i}.xml")))
        .chain([
            ("styles", "styles.xml".to_string()),
            ("sharedStrings", "sharedStrings.xml".to_string()),
        ]);
    for (i, (kind, target)) in targets.enumerate() {
        let _ = write!(
            book_rels,
            "<Relationship Id=\"rId{}\" Type=\"{DOC_REL}/{kind}\" Target=\"{target}\"/>",
            i + 1
        );
    }
    book_rels.push_str("</Relationships>");

    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    let options = SimpleFileOptions::default()
        .compression_method(CompressionMethod::Deflated)
        .last_modified_time(DateTime::DEFAULT)
        .system(System::Dos);
    let mut add = |name: &str, content: &str| -> Result<(), Error> {
        zip.start_file(name, options)
            .map_err(|e| Error::Zip(e.to_string()))?;
        zip.write_all(content.as_bytes())
            .map_err(|e| Error::Zip(e.to_string()))
    };
    add("[Content_Types].xml", &types)?;
    add("_rels/.rels", &root_rels)?;
    add("xl/workbook.xml", &workbook_part(wb))?;
    add("xl/_rels/workbook.xml.rels", &book_rels)?;
    for (i, s) in sheets.iter().enumerate() {
        add(&format!("xl/worksheets/sheet{}.xml", i + 1), s)?;
    }
    add("xl/styles.xml", &styles)?;
    add("xl/sharedStrings.xml", &strings_part(&strings, string_uses))?;
    let done = zip.finish().map_err(|e| Error::Zip(e.to_string()))?;
    Ok(done.into_inner())
}

fn workbook_part(wb: &Workbook) -> String {
    let mut out = format!("{HEADER}<workbook xmlns=\"{MAIN_NS}\" xmlns:r=\"{DOC_REL}\"><sheets>");
    for (i, s) in wb.sheets().iter().enumerate() {
        let n = i + 1;
        let _ = write!(
            out,
            "<sheet name=\"{}\" sheetId=\"{n}\" r:id=\"rId{n}\"/>",
            attribute(s.name())
        );
    }
    out.push_str("</sheets>");
    if !wb.names().is_empty() {
        out.push_str("<definedNames>");
        for n in wb.names() {
            let formula = export(wb, &n.expr);
            let _ = write!(
                out,
                "<definedName name=\"{}\">{}</definedName>",
                attribute(&n.name),
                text(&formula)
            );
        }
        out.push_str("</definedNames>");
    }
    // The stored results are Calx's; let other programs work out their own.
    out.push_str("<calcPr calcId=\"191029\" fullCalcOnLoad=\"1\"/></workbook>");
    out
}

/// A `<t>` element, marked when its outer whitespace matters.
fn push_t(s: &str, out: &mut String) {
    let edge = |c: Option<char>| c.is_some_and(char::is_whitespace);
    if edge(s.chars().next()) || edge(s.chars().next_back()) {
        out.push_str("<t xml:space=\"preserve\">");
    } else {
        out.push_str("<t>");
    }
    out.push_str(&text(s));
    out.push_str("</t>");
}

fn strings_part(strings: &Pool<Arc<str>>, uses: usize) -> String {
    let unique = strings.items.len();
    let mut out =
        format!("{HEADER}<sst xmlns=\"{MAIN_NS}\" count=\"{uses}\" uniqueCount=\"{unique}\">");
    for s in &strings.items {
        out.push_str("<si>");
        push_t(s, &mut out);
        out.push_str("</si>");
    }
    out.push_str("</sst>");
    out
}

// ---- sheets ------------------------------------------------------------

/// Pixels to the character units column widths are stored in.
fn width_units(px: f32) -> f64 {
    ((px as f64 - 5.0) / 7.0).clamp(0.0, 255.0)
}

/// Pixels to points, within the limit the format allows.
fn height_points(px: f32) -> f64 {
    (px as f64 * 72.0 / 96.0).clamp(0.0, 409.5)
}

fn sheet_part(
    wb: &Workbook,
    index: usize,
    s: &Sheet,
    xfs: &HashMap<StyleId, usize>,
    strings: &mut Pool<Arc<str>>,
    string_uses: &mut usize,
) -> String {
    let mut out = format!("{HEADER}<worksheet xmlns=\"{MAIN_NS}\">");
    let (rows, cols) = s.extent();
    let _ = write!(
        out,
        "<dimension ref=\"{}\"/>",
        area_name(0, 0, rows.max(1) - 1, cols.max(1) - 1)
    );

    out.push_str("<sheetViews><sheetView");
    if !s.show_gridlines {
        out.push_str(" showGridLines=\"0\"");
    }
    if index == 0 {
        out.push_str(" tabSelected=\"1\"");
    }
    out.push_str(" workbookViewId=\"0\">");
    if s.frozen_rows > 0 || s.frozen_cols > 0 {
        out.push_str("<pane");
        if s.frozen_cols > 0 {
            let _ = write!(out, " xSplit=\"{}\"", s.frozen_cols);
        }
        if s.frozen_rows > 0 {
            let _ = write!(out, " ySplit=\"{}\"", s.frozen_rows);
        }
        let pane = match (s.frozen_rows > 0, s.frozen_cols > 0) {
            (true, true) => "bottomRight",
            (true, false) => "bottomLeft",
            _ => "topRight",
        };
        let corner = cell_name(s.frozen_rows, s.frozen_cols);
        let _ = write!(
            out,
            " topLeftCell=\"{corner}\" activePane=\"{pane}\" state=\"frozen\"/><selection pane=\"{pane}\"/>"
        );
    }
    out.push_str("</sheetView></sheetViews>");
    let _ = write!(
        out,
        "<sheetFormatPr defaultColWidth=\"{}\" defaultRowHeight=\"{}\" customHeight=\"1\"/>",
        width_units(DEFAULT_COL_WIDTH),
        height_points(DEFAULT_ROW_HEIGHT)
    );

    if !s.col_widths.is_empty() {
        // Neighbouring columns of the same width share one entry.
        let mut runs: Vec<(u32, u32, f32)> = Vec::new();
        for (&c, &w) in &s.col_widths {
            match runs.last_mut() {
                Some(r) if r.1 + 1 == c && r.2 == w => r.1 = c,
                _ => runs.push((c, c, w)),
            }
        }
        out.push_str("<cols>");
        for (a, b, w) in runs {
            let w = width_units(w);
            let _ = write!(
                out,
                "<col min=\"{}\" max=\"{}\" width=\"{w}\" customWidth=\"1\"/>",
                a + 1,
                b + 1
            );
        }
        out.push_str("</cols>");
    }

    let mut lines: BTreeMap<u32, String> =
        s.row_heights.keys().map(|&r| (r, String::new())).collect();
    for (r, c, cell) in s.cells() {
        let line = lines.entry(r).or_default();
        write_cell(wb, s, r, c, &cell, xfs, strings, string_uses, line);
    }
    out.push_str("<sheetData>");
    for (r, cells) in &lines {
        let _ = write!(out, "<row r=\"{}\"", r + 1);
        if let Some(&h) = s.row_heights.get(r) {
            let _ = write!(out, " ht=\"{}\" customHeight=\"1\"", height_points(h));
        }
        let _ = write!(out, ">{cells}</row>");
    }
    out.push_str("</sheetData>");

    // Overlapping or single-cell merges make other programs reject the file.
    let mut merges: Vec<(u32, u32, u32, u32)> = Vec::new();
    for &(r1, c1, r2, c2) in &s.merges {
        let overlaps = merges
            .iter()
            .any(|m| r1 <= m.2 && m.0 <= r2 && c1 <= m.3 && m.1 <= c2);
        if (r1, c1) != (r2, c2) && !overlaps {
            merges.push((r1, c1, r2, c2));
        }
    }
    if !merges.is_empty() {
        let _ = write!(out, "<mergeCells count=\"{}\">", merges.len());
        for (r1, c1, r2, c2) in merges {
            let _ = write!(out, "<mergeCell ref=\"{}\"/>", area_name(r1, c1, r2, c2));
        }
        out.push_str("</mergeCells>");
    }
    out.push_str("</worksheet>");
    out
}

/// The error codes the file format knows. Newer ones are stored as
/// `#VALUE!`, which is also what Excel puts in this place.
fn error_code(e: ErrorKind) -> &'static str {
    match e {
        ErrorKind::Spill | ErrorKind::Calc | ErrorKind::Circ => ErrorKind::Value.as_str(),
        e => e.as_str(),
    }
}

#[allow(clippy::too_many_arguments)]
fn write_cell(
    wb: &Workbook,
    sheet: &Sheet,
    r: u32,
    c: u32,
    cell: &Cell,
    xfs: &HashMap<StyleId, usize>,
    strings: &mut Pool<Arc<str>>,
    string_uses: &mut usize,
    out: &mut String,
) {
    let _ = write!(out, "<c r=\"{}\"", cell_name(r, c));
    match xfs.get(&cell.style) {
        Some(&xf) if xf != 0 => {
            let _ = write!(out, " s=\"{xf}\"");
        }
        _ => {}
    }
    let (kind, value) = match cell.value.scalar() {
        Value::Empty | Value::Array(_) => ("", None),
        Value::Number(n) if n.is_finite() => ("", Some(n.to_string())),
        Value::Number(_) => ("e", Some(ErrorKind::Num.as_str().to_string())),
        Value::Bool(b) => ("b", Some(if *b { "1" } else { "0" }.to_string())),
        Value::Error(e) => ("e", Some(error_code(*e).to_string())),
        Value::Text(t) if cell.formula.is_some() => ("str", Some(text(t))),
        Value::Text(t) => {
            *string_uses += 1;
            ("s", Some(strings.add(t.clone()).to_string()))
        }
    };
    if !kind.is_empty() {
        let _ = write!(out, " t=\"{kind}\"");
    }
    out.push('>');
    if let Some(f) = &cell.formula {
        let body = text(&export(wb, &f.expr));
        let size = match f.spill_size() {
            Some(size) => Some(size),
            None if (f.uses_arrays() || needs_array(wb, &f.expr))
                && sheet.merge_at(r, c).is_none() =>
            {
                Some((1, 1))
            }
            None => None,
        };
        match size {
            Some((rows, cols)) => {
                let area = area_name(r, c, r + rows.max(1) - 1, c + cols.max(1) - 1);
                let _ = write!(out, "<f t=\"array\" ref=\"{area}\">{body}</f>");
            }
            None => {
                let _ = write!(out, "<f>{body}</f>");
            }
        }
    }
    if let Some(v) = value {
        // Text results keep their outer spaces only when told to.
        let keep = if kind == "str" && v.trim() != v {
            " xml:space=\"preserve\""
        } else {
            ""
        };
        let _ = write!(out, "<v{keep}>{v}</v>");
    }
    out.push_str("</c>");
}

// ---- styles ------------------------------------------------------------

#[derive(Clone, PartialEq, Eq, Hash, Default)]
struct Font {
    bold: bool,
    italic: bool,
    underline: bool,
    strike: bool,
    size: Option<u16>,
    color: Option<Rgb>,
}

fn color_xml(tag: &str, c: Rgb) -> String {
    format!("<{tag} rgb=\"FF{}\"/>", c.to_hex())
}

fn font_xml(f: &Font) -> String {
    let mut out = String::from("<font>");
    for (on, tag) in [
        (f.bold, "<b/>"),
        (f.italic, "<i/>"),
        (f.strike, "<strike/>"),
        (f.underline, "<u/>"),
    ] {
        if on {
            out.push_str(tag);
        }
    }
    let _ = write!(out, "<sz val=\"{}\"/>", f.size.unwrap_or(110) as f64 / 10.0);
    if let Some(c) = f.color {
        out.push_str(&color_xml("color", c));
    }
    out.push_str("<name val=\"Calibri\"/><family val=\"2\"/></font>");
    out
}

fn border_xml(b: &Borders) -> String {
    let edge = |tag: &str, e: &Border| {
        let style = match e.kind {
            BorderKind::None => return format!("<{tag}/>"),
            BorderKind::Thin => "thin",
            BorderKind::Medium => "medium",
            BorderKind::Thick => "thick",
            BorderKind::Dashed => "dashed",
            BorderKind::Dotted => "dotted",
            BorderKind::Double => "double",
        };
        let color = e
            .color
            .map_or("<color auto=\"1\"/>".to_string(), |c| color_xml("color", c));
        format!("<{tag} style=\"{style}\">{color}</{tag}>")
    };
    format!(
        "<border>{}{}{}{}<diagonal/></border>",
        edge("left", &b.left),
        edge("right", &b.right),
        edge("top", &b.top),
        edge("bottom", &b.bottom)
    )
}

fn alignment_xml(s: &Style) -> Option<String> {
    let mut out = String::new();
    match s.h_align {
        HAlign::General => {}
        HAlign::Left => out.push_str(" horizontal=\"left\""),
        HAlign::Center => out.push_str(" horizontal=\"center\""),
        HAlign::Right => out.push_str(" horizontal=\"right\""),
    }
    match s.v_align {
        VAlign::Bottom => {}
        VAlign::Middle => out.push_str(" vertical=\"center\""),
        VAlign::Top => out.push_str(" vertical=\"top\""),
    }
    if s.wrap {
        out.push_str(" wrapText=\"1\"");
    }
    if out.is_empty() {
        None
    } else {
        Some(format!("<alignment{out}/>"))
    }
}

fn section(tag: &str, items: &[String], out: &mut String) {
    let _ = write!(
        out,
        "<{tag} count=\"{}\">{}</{tag}>",
        items.len(),
        items.concat()
    );
}

/// `styles.xml`, and which `cellXfs` entry each style in use became.
fn styles_part(wb: &Workbook, used: &BTreeSet<StyleId>) -> (String, HashMap<StyleId, usize>) {
    let mut formats: Pool<Arc<str>> = Pool::new([]);
    let mut fonts = Pool::new([Font::default()]);
    // The format reserves the first two fills.
    let mut fills: Vec<String> = ["none", "gray125"]
        .map(|p| format!("<fill><patternFill patternType=\"{p}\"/></fill>"))
        .to_vec();
    let mut colors: Pool<Rgb> = Pool::new([]);
    let mut borders = Pool::new([Borders::default()]);
    let mut xfs: Pool<String> = Pool::new([]);
    let mut map = HashMap::new();

    for id in std::iter::once(0).chain(used.iter().copied()) {
        let s = wb.styles().get(id);
        let format = if s.is_general() {
            0
        } else {
            match builtin_id(&s.num_fmt) {
                Some(n) => n as usize,
                None => 164 + formats.add(s.num_fmt.clone()),
            }
        };
        let font = fonts.add(Font {
            bold: s.bold,
            italic: s.italic,
            underline: s.underline,
            strike: s.strike,
            size: s.font_size.filter(|&n| n != 110),
            color: s.color,
        });
        let fill = s.fill.map_or(0, |c| 2 + colors.add(c));
        let border = borders.add(s.borders);
        let mut xf = format!(
            "<xf numFmtId=\"{format}\" fontId=\"{font}\" fillId=\"{fill}\" borderId=\"{border}\" xfId=\"0\""
        );
        for (on, name) in [
            (format != 0, "applyNumberFormat"),
            (font != 0, "applyFont"),
            (fill != 0, "applyFill"),
            (border != 0, "applyBorder"),
        ] {
            if on {
                let _ = write!(xf, " {name}=\"1\"");
            }
        }
        match alignment_xml(s) {
            Some(a) => {
                let _ = write!(xf, " applyAlignment=\"1\">{a}</xf>");
            }
            None => xf.push_str("/>"),
        }
        map.insert(id, xfs.add(xf));
    }
    fills.extend(
        colors
            .items
            .iter()
            .map(|&c| format!("<fill><patternFill patternType=\"solid\">{}<bgColor indexed=\"64\"/></patternFill></fill>", color_xml("fgColor", c))),
    );

    let mut out = format!("{HEADER}<styleSheet xmlns=\"{MAIN_NS}\">");
    if !formats.items.is_empty() {
        let items: Vec<String> = formats
            .items
            .iter()
            .enumerate()
            .map(|(i, code)| {
                format!(
                    "<numFmt numFmtId=\"{}\" formatCode=\"{}\"/>",
                    164 + i,
                    attribute(code)
                )
            })
            .collect();
        section("numFmts", &items, &mut out);
    }
    section(
        "fonts",
        &fonts.items.iter().map(font_xml).collect::<Vec<_>>(),
        &mut out,
    );
    section("fills", &fills, &mut out);
    section(
        "borders",
        &borders.items.iter().map(border_xml).collect::<Vec<_>>(),
        &mut out,
    );
    out.push_str("<cellStyleXfs count=\"1\"><xf numFmtId=\"0\" fontId=\"0\" fillId=\"0\" borderId=\"0\"/></cellStyleXfs>");
    section("cellXfs", &xfs.items, &mut out);
    out.push_str(
        "<cellStyles count=\"1\"><cellStyle name=\"Normal\" xfId=\"0\" builtinId=\"0\"/></cellStyles></styleSheet>",
    );
    (out, map)
}
