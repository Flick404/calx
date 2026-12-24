//! Reads workbooks made by openpyxl (see `fixtures/make_fixtures.py`).

use std::path::Path;

use calx_core::*;
use calx_io::Loaded;

fn fixture(name: &str) -> Loaded {
    calx_io::load(
        &Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures")
            .join(name),
    )
    .unwrap()
}

fn at(wb: &Workbook, sheet: usize, name: &str) -> Value {
    let (r, c) = parse_cell(name).unwrap();
    wb.value(sheet, r, c).clone()
}

fn style(wb: &Workbook, name: &str) -> Style {
    let (r, c) = parse_cell(name).unwrap();
    wb.style(0, r, c).clone()
}

#[test]
fn values() {
    let Loaded {
        workbook: wb,
        warnings,
        cached,
    } = fixture("values.xlsx");
    assert!(warnings.is_empty(), "{warnings:?}");
    assert!(cached.is_empty());
    assert_eq!(wb.sheet(0).name(), "Values");
    let expected = [
        Value::Number(42.0),
        Value::Number(-1.5),
        Value::Number(0.1),
        Value::Number(1e300),
        Value::Bool(true),
        Value::Bool(false),
        Value::text("plain"),
        Value::text("  spaces  "),
        Value::text("a < b & \"c\" > 'd'"),
        Value::text("two\nlines"),
        Value::text("żółw 漢字 😀"),
        // openpyxl does not escape this, so by the rules of the format it reads as an A.
        Value::text("A"),
        Value::Error(ErrorKind::Div0),
        Value::Number(45351.0),
        Value::Number(45351.75),
        Value::Number(0.25),
    ];
    for (r, v) in expected.iter().enumerate() {
        assert_eq!(wb.value(0, r as u32, 0), v, "row {}", r + 1);
    }
    assert_eq!(wb.display_text(0, 13, 0), "2024-02-29");
    assert_eq!(at(&wb, 0, "D20"), Value::text("far"));
}

#[test]
fn iso_dates() {
    let wb = fixture("iso_dates.xlsx").workbook;
    assert_eq!(at(&wb, 0, "A1"), Value::Number(45351.0));
    assert_eq!(at(&wb, 0, "A2"), Value::Number(45351.75));
    assert_eq!(wb.display_text(0, 0, 0), "2024-02-29");
}

#[test]
fn formulas() {
    let Loaded {
        workbook: wb,
        warnings,
        ..
    } = fixture("formulas.xlsx");
    for (cell, v) in [
        ("B1", Value::Number(150.0)),
        ("B2", Value::Number(30.0)),
        ("B3", Value::text("big")),
        ("B4", Value::Number(51.0)),
        ("B5", Value::Number(1000.0)),
        ("C1", Value::Number(20.0)),
        ("C5", Value::Number(100.0)),
        ("D1", Value::Error(ErrorKind::Div0)),
    ] {
        assert_eq!(at(&wb, 0, cell), v, "{cell}");
    }
    assert_eq!(at(&wb, 1, "A1"), Value::Number(50.0));
    assert_eq!(at(&wb, 1, "A2"), Value::Number(5.0));
    assert_eq!(at(&wb, 1, "A3"), Value::Error(ErrorKind::Name));
    assert_eq!(wb.formula_text(1, 2, 0).unwrap(), "=NOSUCHFUNCTION(1)");
    assert_eq!(wb.formula_text(0, 3, 1).unwrap(), "='It''s a report'!A1+1");
    assert_eq!(wb.formula_text(0, 0, 2).unwrap(), "=A1:A5*2");
    assert!(wb.cell(0, 4, 2).unwrap().is_spilled());
    let names: Vec<&str> = wb.names().iter().map(|n| n.name.as_str()).collect();
    assert_eq!(names, ["Rate", "Tens", "Local"]);
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(warnings[0].contains("Local"));
}

#[test]
fn styles() {
    let wb = fixture("styles.xlsx").workbook;
    assert_eq!(
        style(&wb, "A1"),
        Style {
            bold: true,
            ..Style::default()
        }
    );
    assert_eq!(
        style(&wb, "A2"),
        Style {
            italic: true,
            underline: true,
            strike: true,
            ..Style::default()
        }
    );
    let a3 = style(&wb, "A3");
    assert_eq!(
        (a3.font_size, a3.color),
        (Some(180), Some(Rgb(0, 0x70, 0xC0)))
    );
    // openpyxl ships the Office 2007 theme: accent 1 is 4F81BD.
    let a4 = style(&wb, "A4").color.unwrap();
    assert_eq!(a4.to_hex(), "95B3D7");
    assert_eq!(style(&wb, "A5").color, Some(Rgb(255, 0, 0)));

    assert_eq!(style(&wb, "B1").fill, Some(Rgb(255, 255, 0)));
    assert_eq!(style(&wb, "B2").fill, Some(Rgb(0xBF, 0xBF, 0xBF)));
    assert_eq!(style(&wb, "B3").fill, Some(Rgb(0xC0, 0x50, 0x4D)));
    assert_eq!(style(&wb, "B4").fill, None);

    let c1 = style(&wb, "C1");
    assert_eq!(
        (c1.h_align, c1.v_align, c1.wrap),
        (HAlign::Center, VAlign::Middle, true)
    );
    let c2 = style(&wb, "C2");
    assert_eq!(
        (c2.h_align, c2.v_align, c2.wrap),
        (HAlign::Right, VAlign::Top, false)
    );

    let b = style(&wb, "D1").borders;
    assert_eq!(b.left, Border::thin());
    assert_eq!(
        b.right,
        Border {
            kind: BorderKind::Double,
            color: Some(Rgb(255, 0, 0))
        }
    );
    assert_eq!(
        (b.top.kind, b.bottom.kind),
        (BorderKind::Dashed, BorderKind::Dotted)
    );

    for (cell, shown) in [
        ("E1", "123450.00%"),
        ("E2", "1,234.50"),
        ("E3", "1903-05-18 at 12:00"),
        ("E4", "1,234.5 kg"),
    ] {
        let (r, c) = parse_cell(cell).unwrap();
        assert_eq!(wb.display_text(0, r, c), shown);
    }
    assert_eq!(at(&wb, 0, "F1"), Value::Empty);
    assert_eq!(style(&wb, "F1").fill, Some(Rgb(0, 255, 0)));
}

#[test]
fn layout() {
    let Loaded {
        workbook: wb,
        warnings,
        ..
    } = fixture("layout.xlsx");
    assert!(warnings.is_empty(), "{warnings:?}");
    let s = wb.sheet(0);
    assert_eq!(s.merges, [(0, 0, 1, 2), (4, 4, 8, 4)]);
    assert_eq!(
        (s.col_width(0), s.col_width(1), s.col_width(3)),
        (145.0, DEFAULT_COL_WIDTH, 37.0)
    );
    assert_eq!((s.row_height(0), s.row_height(6)), (40.0, 17.0));
    let frozen: Vec<_> = wb
        .sheets()
        .iter()
        .map(|s| (s.frozen_rows, s.frozen_cols))
        .collect();
    assert_eq!(frozen, [(2, 1), (1, 0), (0, 2)]);
    assert_eq!(
        (s.show_gridlines, wb.sheet(1).show_gridlines),
        (true, false)
    );
}

/// Damaged files must give an error or a partial workbook, never a panic.
#[test]
fn damaged_files_do_not_panic() {
    use std::io::{Cursor, Read, Write};
    let mut seed = 1u64;
    let mut random = |n: usize| {
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (seed >> 33) as usize % n.max(1)
    };
    for name in ["values.xlsx", "formulas.xlsx", "styles.xlsx", "layout.xlsx"] {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures")
            .join(name);
        let bytes = std::fs::read(path).unwrap();
        for _ in 0..60 {
            let mut b = bytes.clone();
            b.truncate(random(b.len()));
            let _ = calx_io::read_xlsx(&b);
            let mut b = bytes.clone();
            let i = random(b.len());
            b[i] ^= 1 << random(8);
            let _ = calx_io::read_xlsx(&b);
        }

        // Damage inside the parts, which the checksums above would catch.
        let mut zip = zip::ZipArchive::new(Cursor::new(&bytes)).unwrap();
        let mut parts = Vec::new();
        for i in 0..zip.len() {
            let mut f = zip.by_index(i).unwrap();
            let mut data = Vec::new();
            f.read_to_end(&mut data).unwrap();
            parts.push((f.name().unwrap().into_owned(), data));
        }
        for round in 0..400 {
            let mut out = zip::ZipWriter::new(Cursor::new(Vec::new()));
            let hit = random(parts.len());
            for (i, (name, data)) in parts.iter().enumerate() {
                let mut data = data.clone();
                if i == hit && !data.is_empty() {
                    match round % 4 {
                        0 => data.truncate(random(data.len())),
                        1 => {
                            let (a, n) = (random(data.len()), random(40));
                            data.drain(a..(a + n).min(data.len()));
                        }
                        _ => {
                            for _ in 0..5 {
                                let p = random(data.len());
                                data[p] = b"0123456789<>/\"&-:;$#(){}A\xC3"[random(26)];
                            }
                        }
                    }
                }
                let options = zip::write::SimpleFileOptions::default();
                out.start_file(name.as_str(), options).unwrap();
                out.write_all(&data).unwrap();
            }
            let _ = calx_io::read_xlsx(&out.finish().unwrap().into_inner());
        }
    }
}
