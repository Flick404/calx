//! Round trips through .xlsx, and hand-written files with features other
//! programs use but Calx does not write.

use std::io::{Cursor, Read, Write};

use calx_core::*;
use calx_io::{read_xlsx, write_xlsx, CachedValue, Error, Loaded};

fn round_trip(wb: &Workbook) -> Workbook {
    let loaded = read_xlsx(&write_xlsx(wb).unwrap()).unwrap();
    assert!(loaded.warnings.is_empty(), "{:?}", loaded.warnings);
    loaded.workbook
}

fn part(bytes: &[u8], name: &str) -> String {
    let mut zip = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
    let mut out = String::new();
    zip.by_name(name).unwrap().read_to_string(&mut out).unwrap();
    out
}

fn pack(parts: &[(&str, &str)]) -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (name, content) in parts {
        zip.start_file(*name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(content.as_bytes()).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

const WORKBOOK: &str = r#"<workbook xmlns:r="r"><sheets><sheet name="One" sheetId="1" r:id="rId1"/></sheets></workbook>"#;
const RELS: &str = r#"<Relationships>
    <Relationship Id="rId1" Type="x/worksheet" Target="/xl/worksheets/sheet1.xml"/></Relationships>"#;

/// A minimal file around the given sheet content.
fn with_sheet(body: &str) -> Vec<u8> {
    pack(&[
        ("xl/workbook.xml", WORKBOOK),
        ("xl/_rels/workbook.xml.rels", RELS),
        (
            "xl/worksheets/sheet1.xml",
            &format!("<worksheet>{body}</worksheet>"),
        ),
    ])
}

fn read_sheet(body: &str) -> Loaded {
    read_xlsx(&with_sheet(body)).unwrap()
}

fn num(n: f64) -> Value {
    Value::Number(n)
}

#[test]
fn values_of_every_type() {
    let mut wb = Workbook::new();
    let mut values = vec![
        num(0.0),
        num(0.1 + 0.2),
        num(-1.0 / 3.0),
        num(f64::MAX),
        num(f64::MIN_POSITIVE),
        num(9007199254740993.0),
        Value::Bool(true),
        Value::Bool(false),
    ];
    values.extend(ErrorKind::ALL[..7].iter().map(|&e| Value::Error(e)));
    for s in [
        "text",
        "123",
        "TRUE",
        "=not a formula",
        "'quoted",
        "a \"b\" 'c'",
        "<b> & </b> ]]>",
        " leading",
        "trailing ",
        "\n",
        "line\nbreak",
        "carriage\r\nreturn",
        "tab\there",
        "bell\u{7}",
        "_x0041_ stays",
        "&amp;",
        "żółw 漢字 😀",
        "\u{A0}nbsp",
        "\u{FFFF}",
    ] {
        values.push(Value::text(s));
        values.push(Value::text(s)); // shared strings are reused
    }
    for (i, v) in values.iter().enumerate() {
        wb.set_value(0, i as u32, 0, v.clone());
        // The same text as a formula result.
        if let Value::Text(t) = v {
            wb.set_formula(0, i as u32, 1, &format!("\"{}\"", t.replace('"', "\"\"")))
                .unwrap();
        }
    }
    wb.recalc();
    let bytes = write_xlsx(&wb).unwrap();
    let Loaded {
        workbook: back,
        cached,
        ..
    } = read_xlsx(&bytes).unwrap();
    for (i, v) in values.iter().enumerate() {
        assert_eq!(back.value(0, i as u32, 0), v, "row {i}");
        if v.is_text() {
            assert_eq!(back.value(0, i as u32, 1), v, "formula in row {i}");
        }
    }
    for c in &cached {
        assert_eq!(
            &c.value,
            wb.value(0, c.row, 1),
            "stored result in row {}",
            c.row
        );
    }
    assert_eq!(cached.len(), 38);
}

#[test]
fn formulas_across_sheets_and_spills() {
    let mut wb = Workbook::new();
    wb.add_sheet("My 'other' & <sheet>").unwrap();
    for i in 0..3 {
        wb.set_value(0, i, 0, num(i as f64 + 1.0));
    }
    // Points at a later sheet.
    wb.set_formula(0, 0, 1, "SUM('My ''other'' & <sheet>'!A1:A3)")
        .unwrap();
    wb.set_formula(1, 0, 0, "Sheet1!A1:A3*2").unwrap();
    wb.set_formula(1, 0, 2, "SUM(A1#)").unwrap();
    wb.set_formula(1, 1, 2, "IF(Sheet1!$A$1<>1,\"a&b\",{1,2;3,4})")
        .unwrap();
    wb.recalc();
    assert_eq!(wb.value(0, 0, 1), &num(12.0));

    let bytes = write_xlsx(&wb).unwrap();
    let xml = part(&bytes, "xl/worksheets/sheet2.xml");
    assert!(
        xml.contains(r#"<c r="A1"><f t="array" ref="A1:A3">Sheet1!A1:A3*2</f><v>2</v></c>"#),
        "{xml}"
    );
    assert!(xml.contains(r#"<c r="A2"><v>4</v></c>"#), "{xml}");
    assert!(xml.contains("<f>SUM(_xlfn.ANCHORARRAY(A1))</f>"), "{xml}");

    let back = round_trip(&wb);
    for (s, sheet) in wb.sheets().iter().enumerate() {
        for (r, c, cell) in sheet.cells() {
            assert_eq!(back.value(s, r, c), &cell.value);
            assert_eq!(back.formula_text(s, r, c), wb.formula_text(s, r, c));
            assert_eq!(back.cell(s, r, c).unwrap().is_spilled(), cell.is_spilled());
        }
    }
}

#[test]
fn single_results_calculated_from_ranges_are_marked_as_arrays() {
    let mut wb = Workbook::new();
    wb.define_name("Nums", "Sheet1!$A$1:$A$3").unwrap();
    let cases = [
        ("SUM(A1:A3*2)", true),
        ("SUM(ABS(A1:A3))", true),
        ("SUM(Nums*2)", true),
        ("SUM(IF(A1:A3>1,A1:A3))", true),
        ("SUM(A1:A3)*2", false),
        ("SUM(Nums)", false),
        ("SUMPRODUCT(A1:A3*A1:A3)", false),
        ("ROUND(A1,2)+1", false),
    ];
    for (i, (f, _)) in cases.iter().enumerate() {
        wb.set_formula(0, i as u32, 3, f).unwrap();
    }
    wb.recalc();
    let xml = part(&write_xlsx(&wb).unwrap(), "xl/worksheets/sheet1.xml");
    for (i, (f, array)) in cases.iter().enumerate() {
        let f = f.replace('>', "&gt;");
        let cell = cell_name(i as u32, 3);
        let expected = if *array {
            format!("<f t=\"array\" ref=\"{cell}\">{f}</f>")
        } else {
            format!("<f>{f}</f>")
        };
        assert!(xml.contains(&expected), "{expected} in {xml}");
    }
}

#[test]
fn unusual_formulas_survive() {
    let mut wb = Workbook::new();
    let texts = [
        "1+",
        "NOSUCH(1,2)",
        "BYROW(A1:B2,LAMBDA(r,SUM(r)))",
        "Missing!A1",
    ];
    for (i, f) in texts.iter().enumerate() {
        wb.set_formula_lenient(0, i as u32, 3, f);
    }
    wb.recalc();
    let bytes = write_xlsx(&wb).unwrap();
    let xml = part(&bytes, "xl/worksheets/sheet1.xml");
    assert!(
        xml.contains("_xlfn.BYROW(A1:B2,_xlfn.LAMBDA(_xlpm.r,SUM(_xlpm.r)))"),
        "{xml}"
    );
    let Loaded {
        workbook: back,
        warnings,
        ..
    } = read_xlsx(&bytes).unwrap();
    for (i, f) in texts.iter().enumerate() {
        assert_eq!(back.formula_text(0, i as u32, 3).unwrap(), format!("={f}"));
    }
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(warnings[0].starts_with("Sheet1!D1"));
}

#[test]
fn styles_and_formats() {
    let mut wb = Workbook::new();
    let base = Style::default;
    let edge = |kind| Border {
        kind,
        color: Some(Rgb(1, 2, 3)),
    };
    let mut styles = vec![
        Style {
            bold: true,
            ..base()
        },
        Style {
            italic: true,
            ..base()
        },
        Style {
            underline: true,
            ..base()
        },
        Style {
            strike: true,
            ..base()
        },
        Style {
            font_size: Some(105),
            ..base()
        },
        Style {
            color: Some(Rgb(0, 0, 0)),
            ..base()
        },
        Style {
            color: Some(Rgb(255, 255, 255)),
            fill: Some(Rgb(0, 0, 0)),
            ..base()
        },
        Style {
            h_align: HAlign::Left,
            v_align: VAlign::Top,
            ..base()
        },
        Style {
            h_align: HAlign::Center,
            v_align: VAlign::Middle,
            ..base()
        },
        Style {
            h_align: HAlign::Right,
            wrap: true,
            ..base()
        },
        Style {
            borders: Borders::all(Border::thin()),
            ..base()
        },
        Style {
            borders: Borders {
                top: edge(BorderKind::Medium),
                bottom: edge(BorderKind::Thick),
                left: edge(BorderKind::Dashed),
                right: edge(BorderKind::Dotted),
            },
            ..base()
        },
        Style {
            borders: Borders {
                top: edge(BorderKind::Double),
                ..Borders::default()
            },
            ..base()
        },
    ];
    for code in [
        "0.00",
        "#,##0.00",
        "0%",
        "m/d/yyyy",
        "yyyy-mm-dd",
        "\"<&>\" 0.0",
        "[Red]0;[Blue]-0;\"zero\"",
        "@",
    ] {
        styles.push(base().with_format(code));
    }
    for (i, s) in styles.iter().enumerate() {
        // Some with a value, some without.
        if i % 2 == 0 {
            wb.set_value(0, i as u32, 2, num(1.5));
        }
        wb.set_style(0, i as u32, 2, s.clone());
        wb.set_style(0, i as u32, 3, s.clone());
    }
    let bytes = write_xlsx(&wb).unwrap();
    let back = round_trip(&wb);
    for (i, s) in styles.iter().enumerate() {
        assert_eq!(back.style(0, i as u32, 2), s, "row {i}");
        assert_eq!(back.style(0, i as u32, 3), s, "row {i}");
    }
    let xml = part(&bytes, "xl/styles.xml");
    assert!(xml.contains(&format!("<cellXfs count=\"{}\">", styles.len() + 1)));
    assert!(
        xml.contains(r#"<numFmts count="3"><numFmt numFmtId="164" formatCode="yyyy-mm-dd"/>"#),
        "{xml}"
    );
    assert!(xml.contains(r#"<xf numFmtId="14""#));
}

#[test]
fn layout_and_names() {
    let mut wb = Workbook::new();
    wb.add_sheet("Second").unwrap();
    wb.define_name("Rate", "Sheet1!$B$1").unwrap();
    wb.define_name("Total", "SUM(Second!$A:$A)*Rate").unwrap();
    wb.set_formula(0, 0, 0, "Total").unwrap();
    wb.set_value(0, 0, 1, num(3.0));
    wb.set_value(1, 4, 0, num(5.0));
    let s = wb.sheet_mut(0);
    for c in [0, 1, 2, 5] {
        s.col_widths.insert(c, 120.0);
    }
    s.col_widths.insert(6, 33.0);
    s.row_heights.insert(0, 31.0);
    s.row_heights.insert(40, 22.0);
    s.merges = vec![(2, 0, 3, 1), (5, 5, 5, 8)];
    s.show_gridlines = false;
    s.frozen_cols = 2;
    wb.sheet_mut(1).frozen_rows = 1;
    wb.recalc();
    let back = round_trip(&wb);
    for (a, b) in wb.sheets().iter().zip(back.sheets()) {
        assert_eq!(
            (&a.col_widths, &a.row_heights, &a.merges),
            (&b.col_widths, &b.row_heights, &b.merges)
        );
        assert_eq!(
            (a.frozen_rows, a.frozen_cols),
            (b.frozen_rows, b.frozen_cols)
        );
        assert_eq!(a.show_gridlines, b.show_gridlines);
    }
    assert_eq!(back.value(0, 0, 0), &num(15.0));
    let names: Vec<_> = back
        .names()
        .iter()
        .map(|n| (n.name.clone(), back.print_expr(&n.expr, false)))
        .collect();
    assert_eq!(
        names,
        [
            ("Rate".to_string(), "Sheet1!$B$1".to_string()),
            ("Total".to_string(), "SUM(Second!$A:$A)*Rate".to_string())
        ]
    );
}

#[test]
fn output_is_deterministic() {
    let build = || {
        let mut wb = Workbook::new();
        for i in 0..50u32 {
            wb.set_value(0, i, 0, Value::text(format!("t{}", i % 7)));
            wb.set_style(
                0,
                i,
                1,
                Style {
                    color: Some(Rgb(i as u8, 0, 0)),
                    ..Style::default()
                },
            );
            wb.set_style(
                0,
                i,
                2,
                Style::default().with_format(&format!("0.{}\"x\"", "0".repeat(i as usize % 9 + 1))),
            );
        }
        write_xlsx(&wb).unwrap()
    };
    assert_eq!(build(), build());
    // A second trip changes nothing either.
    let once = write_xlsx(&read_xlsx(&build()).unwrap().workbook).unwrap();
    let twice = write_xlsx(&read_xlsx(&once).unwrap().workbook).unwrap();
    assert_eq!(once, twice);
}

#[test]
fn shared_formulas() {
    let Loaded {
        workbook: wb,
        warnings,
        cached,
    } = read_sheet(
        r#"<sheetData>
        <row r="1"><c r="A1"><v>1</v></c><c r="B1"><f t="shared" ref="B1:B3" si="0">A1*$A$1+SUM(A$1:A1)</f><v>2</v></c>
            <c r="C1"><f t="shared" ref="C1:D1" si="1">A1&amp;"x"</f><v>0</v></c><c r="D1" t="str"><f t="shared" si="1"/><v>2x</v></c></row>
        <row r="2"><c r="A2"><v>2</v></c><c r="B2"><f t="shared" si="0"/><v>5</v></c></row>
        <row r="3"><c r="A3"><v>3</v></c><c r="B3"><f t="shared" si="0"></f><v>9</v></c><c r="C3"><f t="shared" si="7"/><v>8</v></c></row>
        </sheetData>"#,
    );
    assert_eq!(wb.formula_text(0, 2, 1).unwrap(), "=A3*$A$1+SUM(A$1:A3)");
    assert_eq!(wb.value(0, 2, 1), &num(9.0));
    assert_eq!(wb.value(0, 0, 3), &Value::text("2x"));
    assert_eq!(cached.len(), 5);
    assert!(cached.contains(&CachedValue {
        sheet: 0,
        row: 1,
        col: 1,
        value: num(5.0)
    }));
    // A follower without a master keeps its value.
    assert_eq!(wb.value(0, 2, 2), &num(8.0));
    assert_eq!(warnings.len(), 1, "{warnings:?}");
}

#[test]
fn array_formulas() {
    let Loaded {
        workbook: wb,
        warnings,
        cached,
    } = read_sheet(
        r#"<sheetData>
        <row r="2"><c r="A2"><v>1</v></c><c r="B2"><f t="array" ref="B2:B4">A2:A4*10</f><v>10</v></c><c r="C2"><v>7</v></c></row>
        <row r="3"><c r="A3"><v>2</v></c><c r="B3"><v>20</v></c><c r="C3"><v>7</v></c></row>
        <row r="4"><c r="A4"><v>3</v></c><c r="B4"><v>30</v></c></row>
        <row r="5"><c r="B5"><v>99</v></c></row></sheetData>"#,
    );
    assert!(warnings.is_empty());
    let column: Vec<_> = (1..5).map(|r| wb.value(0, r, 1).clone()).collect();
    assert_eq!(column, [num(10.0), num(20.0), num(30.0), num(99.0)]);
    assert!(wb.cell(0, 2, 1).unwrap().is_spilled());
    assert_eq!(wb.value(0, 2, 2), &num(7.0));
    assert_eq!(
        cached,
        [CachedValue {
            sheet: 0,
            row: 1,
            col: 1,
            value: num(10.0)
        }]
    );
}

#[test]
fn cell_types_and_missing_addresses() {
    let bytes = pack(&[
        ("xl/workbook.xml", WORKBOOK),
        ("xl/_rels/workbook.xml.rels", RELS),
        (
            "xl/sharedStrings.xml",
            r#"<sst><si><t>plain</t></si><si><r><rPr><b/></rPr><t xml:space="preserve">rich </t></r><r><t>text</t></r>
            <rPh sb="0" eb="1"><t>phonetic</t></rPh></si><si><t>a_x000D_b &#x41;&lt;</t></si><si/></sst>"#,
        ),
        (
            "xl/worksheets/sheet1.xml",
            r#"<x:worksheet xmlns:x="m"><x:sheetData>
            <x:row><x:c t="s"><x:v>0</x:v></x:c><x:c t="s"><x:v>1</x:v></x:c><x:c t="s"><x:v>2</x:v></x:c><x:c t="s"><x:v>99</x:v></x:c></x:row>
            <x:row><x:c t="b"><x:v>1</x:v></x:c><x:c t="e"><x:v>#REF!</x:v></x:c><x:c t="n"><x:v>1.5E2</x:v></x:c>
                <x:c t="inlineStr"><x:is><x:t>in</x:t></x:is></x:c><x:c t="str"><x:v> s </x:v></x:c></x:row>
            <x:row r="5"><x:c t="d"><x:v>2024-01-31</x:v></x:c><x:c r="C5"><x:v>nonsense</x:v></x:c><x:c><x:v>4</x:v></x:c></x:row>
            </x:sheetData></x:worksheet>"#,
        ),
    ]);
    let Loaded {
        workbook: wb,
        warnings,
        ..
    } = read_xlsx(&bytes).unwrap();
    let row = |r: u32| -> Vec<Value> { (0..5).map(|c| wb.value(0, r, c).clone()).collect() };
    let t = |s: &str| Value::text(s);
    assert_eq!(
        row(0),
        [
            t("plain"),
            t("rich text"),
            t("a\rb A<"),
            Value::Empty,
            Value::Empty
        ]
    );
    assert_eq!(
        row(1),
        [
            Value::Bool(true),
            Value::Error(ErrorKind::Ref),
            num(150.0),
            t("in"),
            t(" s ")
        ]
    );
    assert_eq!(
        row(4),
        [
            num(45322.0),
            Value::Empty,
            Value::Empty,
            num(4.0),
            Value::Empty
        ]
    );
    assert_eq!(wb.display_text(0, 4, 0), "2024-01-31");
    assert_eq!(warnings.len(), 2, "{warnings:?}");
}

#[test]
fn workbook_oddities_become_warnings() {
    let bytes = pack(&[
        (
            "_rels/.rels",
            r#"<Relationships><Relationship Id="a" Type="x/officeDocument" Target="/book/main.xml"/></Relationships>"#,
        ),
        (
            "book/main.xml",
            r#"<workbook xmlns:r="r"><workbookPr date1904="1"/><sheets>
            <sheet name="Chart" sheetId="1" r:id="c"/><sheet name="A/B" sheetId="2" r:id="s"/></sheets>
            <definedNames><definedName name="_xlnm.Print_Area" localSheetId="1">A1</definedName>
            <definedName name="Bad">1+</definedName><definedName name="Good">10*2</definedName></definedNames></workbook>"#,
        ),
        (
            "book/_rels/main.xml.rels",
            r#"<Relationships><Relationship Id="c" Type="x/chartsheet" Target="c.xml"/>
            <Relationship Id="s" Type="x/worksheet" Target="S.xml"/></Relationships>"#,
        ),
        ("book/c.xml", "<chartsheet/>"),
        (
            "book/s.xml",
            r#"<worksheet><sheetData><row r="1"><c r="A1"><f>Good+1</f></c><c r="B1"><f>[1]Other!A1</f><v>3</v></c></row></sheetData>
            <drawing/><extLst><ext><f>1</f><v>2</v></ext></extLst></worksheet>"#,
        ),
    ]);
    let Loaded {
        workbook: wb,
        warnings,
        cached,
    } = read_xlsx(&bytes).unwrap();
    assert_eq!(wb.sheet_count(), 1);
    assert_eq!(wb.sheet(0).name(), "Sheet1");
    assert_eq!(wb.value(0, 0, 0), &num(21.0));
    assert_eq!(wb.formula_text(0, 0, 1).unwrap(), "=[1]Other!A1");
    assert_eq!(cached.len(), 1);
    let all = warnings.join("\n");
    for expected in ["1904", "Chart", "A/B", "Bad", "One!B1", "charts and images"] {
        let expected = expected.replace("One!", "Sheet1!");
        assert!(all.contains(&expected), "{expected} in {all}");
    }
    assert_eq!(warnings.len(), 6, "{all}");
}

#[test]
fn files_that_cannot_be_read() {
    assert!(matches!(read_xlsx(b""), Err(Error::Zip(_))));
    assert!(matches!(read_xlsx(b"plain text"), Err(Error::Zip(_))));
    assert!(matches!(
        read_xlsx(&[0xD0, 0xCF, 0x11, 0xE0, 0, 0]),
        Err(Error::Format(_))
    ));
    assert!(matches!(
        read_xlsx(&pack(&[("a.txt", "x")])),
        Err(Error::Format(_))
    ));
    assert!(matches!(
        read_xlsx(&pack(&[("xl/workbook.xml", "<workbook/>")])),
        Err(Error::Format(_))
    ));
    let cut = pack(&[
        ("xl/workbook.xml", WORKBOOK),
        ("xl/_rels/workbook.xml.rels", RELS),
        (
            "xl/worksheets/sheet1.xml",
            "<worksheet><sheetData><row r=\"1\">",
        ),
    ]);
    assert!(matches!(read_xlsx(&cut), Err(Error::Xml(_))));
    assert!(write_xlsx(&Workbook::empty()).is_err());
}
