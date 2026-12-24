//! Writes the workbook that `fixtures/check_sample.py` inspects with openpyxl,
//! and checks that Calx reads it back unchanged.

use std::path::Path;

use calx_core::*;

fn sample() -> Workbook {
    let mut wb = Workbook::new();
    wb.rename_sheet(0, "Data").unwrap();
    wb.add_sheet("It's <2> & more").unwrap();
    for (r, v) in [
        Value::Number(10.0),
        Value::Number(20.25),
        Value::Number(-0.1),
        Value::Number(1e-300),
        Value::Bool(true),
        Value::Error(ErrorKind::NA),
        Value::text("plain"),
        Value::text("  outer spaces "),
        Value::text("<tag> & \"quotes\" 'single'"),
        Value::text("two\nlines"),
        Value::text("żółw 漢字 😀"),
    ]
    .into_iter()
    .enumerate()
    {
        wb.set_value(0, r as u32, 0, v);
    }
    wb.set_input(0, 11, 0, "2024-02-29").unwrap();
    wb.set_value(1, 0, 0, Value::Number(7.0));
    wb.define_name("Rate", "Data!$A$1").unwrap();
    for (r, f) in [
        "=SUM(A1:A3)",
        "=IF(A1>5,\"<big>\",\"small\")",
        "='It''s <2> & more'!A1*2",
        "=1/0",
        "=A1>5",
        "=Rate*2",
    ]
    .iter()
    .enumerate()
    {
        wb.set_input(0, r as u32, 1, f).unwrap();
    }
    wb.set_input(0, 0, 2, "=A1:A3*2").unwrap();
    wb.set_input(0, 0, 3, "=SUM(A1:A3*2)").unwrap();

    let border = |kind, color| Border { kind, color };
    let style = Style {
        bold: true,
        italic: true,
        underline: true,
        strike: true,
        font_size: Some(140),
        color: Some(Rgb(0, 0x70, 0xC0)),
        fill: Some(Rgb(255, 255, 0)),
        h_align: HAlign::Center,
        v_align: VAlign::Middle,
        wrap: true,
        borders: Borders {
            left: border(BorderKind::Thin, None),
            right: border(BorderKind::Double, Some(Rgb(255, 0, 0))),
            top: border(BorderKind::Dashed, None),
            bottom: Border::default(),
        },
        ..Style::default()
    };
    wb.set_value(0, 0, 4, Value::text("styled"));
    wb.set_style(0, 0, 4, style);
    wb.set_value(0, 1, 4, Value::Number(1234.5));
    wb.set_style(0, 1, 4, Style::default().with_format("#,##0.0 \"kg\""));
    wb.set_value(0, 2, 4, Value::Number(0.5));
    wb.set_style(0, 2, 4, Style::default().with_format("0.00%"));

    wb.set_col_width(0, 1, Some(150.0));
    wb.set_row_height(0, 1, Some(40.0));
    let s = wb.sheet_mut(0);
    s.frozen_rows = 2;
    s.frozen_cols = 1;
    s.merges.push((0, 5, 1, 6));
    wb.sheet_mut(1).show_gridlines = false;
    wb.recalc();
    wb
}

#[test]
fn sample_survives_a_save_and_a_load() {
    let wb = sample();
    let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join("calx_sample.xlsx");
    calx_io::save(&wb, &path).unwrap();
    let loaded = calx_io::load(&path).unwrap();
    assert!(loaded.warnings.is_empty(), "{:?}", loaded.warnings);
    let back = loaded.workbook;
    for (i, s) in wb.sheets().iter().enumerate() {
        assert_eq!(back.sheet(i).name(), s.name());
        assert_eq!(back.sheet(i).cells().count(), s.cells().count());
        for (r, c, cell) in s.cells() {
            assert_eq!(back.value(i, r, c), &cell.value, "{}", cell_name(r, c));
            assert_eq!(back.formula_text(i, r, c), wb.formula_text(i, r, c));
            assert_eq!(back.style(i, r, c), wb.style(i, r, c));
        }
        let t = back.sheet(i);
        assert_eq!(
            (&t.col_widths, &t.row_heights, &t.merges),
            (&s.col_widths, &s.row_heights, &s.merges)
        );
        assert_eq!(
            (t.frozen_rows, t.frozen_cols, t.show_gridlines),
            (s.frozen_rows, s.frozen_cols, s.show_gridlines)
        );
    }
    // Every formula has its result stored, and Calx gets the same again.
    assert_eq!(loaded.cached.len(), 8);
    for c in &loaded.cached {
        assert_eq!(back.value(c.sheet, c.row, c.col), &c.value);
    }
    assert!(!back.can_undo());
}
