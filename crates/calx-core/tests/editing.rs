//! Copy and paste, fill, sort, and the clipboard text formats.

use calx_core::{Paste, Value, Workbook};

fn build(cells: &[(&str, &str)]) -> Workbook {
    let mut wb = Workbook::new();
    for (addr, input) in cells {
        let (row, col) = calx_core::parse_cell(addr).unwrap();
        wb.set_input(0, row, col, input).unwrap();
    }
    wb.recalc();
    wb
}

fn at(addr: &str) -> (u32, u32) {
    calx_core::parse_cell(addr).unwrap()
}

fn value(wb: &Workbook, addr: &str) -> Value {
    let (r, c) = at(addr);
    wb.value(0, r, c).clone()
}

fn formula(wb: &Workbook, addr: &str) -> String {
    let (r, c) = at(addr);
    wb.formula_text(0, r, c).unwrap_or_default()
}

fn column(wb: &Workbook, col: u32, rows: std::ops::RangeInclusive<u32>) -> Vec<String> {
    rows.map(|r| wb.display_text(0, r, col)).collect()
}

#[test]
fn pasting_a_formula_moves_its_relative_references() {
    let mut wb = build(&[
        ("A1", "1"),
        ("A2", "2"),
        ("B1", "=A1*2"),
        ("C1", "=$A$1+A1"),
        ("D1", "=A$1+$A1"),
    ]);
    let clip = wb.copy(0, (0, 1, 0, 3)); // B1:D1
    wb.paste(0, (1, 1, 1, 1), &clip, Paste::All, true); // to B2
    wb.recalc();
    assert_eq!(formula(&wb, "B2"), "=A2*2");
    assert_eq!(formula(&wb, "C2"), "=$A$1+A2");
    assert_eq!(formula(&wb, "D2"), "=A$1+$A2");
    assert_eq!(value(&wb, "B2"), Value::Number(4.0));
    // Pasting somewhere the reference cannot follow gives #REF!.
    let clip = wb.copy(0, (0, 1, 0, 1)); // B1: =A1*2
    wb.paste(0, (0, 0, 0, 0), &clip, Paste::All, true); // to A1: A1 would become column -1
    assert_eq!(formula(&wb, "A1"), "=#REF!*2");
}

#[test]
fn a_cut_keeps_references_as_they_are() {
    let mut wb = build(&[("A1", "5"), ("B1", "=A1*2")]);
    let clip = wb.copy(0, (0, 1, 0, 1));
    wb.paste(0, (4, 4, 4, 4), &clip, Paste::All, false);
    assert_eq!(formula(&wb, "E5"), "=A1*2");
}

#[test]
fn paste_modes() {
    let mut wb = build(&[("A1", "2"), ("B1", "=A1*10")]);
    wb.update_styles(0, (0, 1, 0, 1), &|s| s.bold = true);
    let clip = wb.copy(0, (0, 1, 0, 1));
    wb.paste(0, (1, 1, 1, 1), &clip, Paste::Values, true);
    wb.paste(0, (2, 1, 2, 1), &clip, Paste::Formats, true);
    wb.paste(0, (3, 1, 3, 1), &clip, Paste::Formulas, true);
    wb.recalc();
    assert_eq!(formula(&wb, "B2"), "");
    assert_eq!(value(&wb, "B2"), Value::Number(20.0));
    assert!(!wb.style(0, 1, 1).bold);
    assert_eq!(value(&wb, "B3"), Value::Empty);
    assert!(wb.style(0, 2, 1).bold);
    assert_eq!(formula(&wb, "B4"), "=A4*10");
    assert!(!wb.style(0, 3, 1).bold);
}

#[test]
fn a_paste_tiles_over_a_larger_selection() {
    let mut wb = build(&[("A1", "1"), ("A2", "2")]);
    let clip = wb.copy(0, (0, 0, 1, 0));
    let written = wb.paste(0, (0, 2, 5, 3), &clip, Paste::All, true); // C1:D6
    assert_eq!(written, (0, 2, 5, 3));
    assert_eq!(column(&wb, 2, 0..=5), ["1", "2", "1", "2", "1", "2"]);
    assert_eq!(column(&wb, 3, 0..=5), ["1", "2", "1", "2", "1", "2"]);
    // One undo removes the whole paste.
    assert!(wb.undo());
    assert_eq!(value(&wb, "C1"), Value::Empty);
    assert_eq!(value(&wb, "D6"), Value::Empty);
}

#[test]
fn filling_down_continues_sequences() {
    let mut wb = build(&[
        ("A1", "1"),
        ("A2", "2"),
        ("B1", "10"),
        ("B2", "7.5"),
        ("C1", "Item 1"),
        ("D1", "Mon"),
        ("E1", "January"),
        ("F1", "x"),
        ("G1", "5"),
        ("H1", "=A1*2"),
        ("I1", "Q01"),
        ("I2", "Q03"),
    ]);
    wb.fill(0, (0, 0, 1, 8), (0, 0, 5, 8));
    wb.recalc();
    assert_eq!(column(&wb, 0, 0..=5), ["1", "2", "3", "4", "5", "6"]);
    assert_eq!(
        column(&wb, 1, 0..=5),
        ["10", "7.5", "5", "2.5", "0", "-2.5"]
    );
    assert_eq!(
        column(&wb, 8, 0..=5),
        ["Q01", "Q03", "Q05", "Q07", "Q09", "Q11"]
    );
    // The two-row source in column H is a formula above a blank, and the pair repeats.
    assert_eq!(formula(&wb, "H5"), "=A5*2");
    assert_eq!(value(&wb, "H5"), Value::Number(10.0));
    assert_eq!(value(&wb, "H6"), Value::Empty);
    // Single source cells.
    let mut wb = build(&[
        ("C1", "Item 1"),
        ("D1", "Mon"),
        ("E1", "January"),
        ("F1", "x"),
        ("G1", "5"),
        ("H1", "NOV"),
    ]);
    wb.fill(0, (0, 2, 0, 7), (0, 2, 3, 7));
    assert_eq!(
        column(&wb, 2, 0..=3),
        ["Item 1", "Item 2", "Item 3", "Item 4"]
    );
    assert_eq!(column(&wb, 3, 0..=3), ["Mon", "Tue", "Wed", "Thu"]);
    assert_eq!(
        column(&wb, 4, 0..=3),
        ["January", "February", "March", "April"]
    );
    assert_eq!(column(&wb, 5, 0..=3), ["x", "x", "x", "x"]);
    assert_eq!(column(&wb, 6, 0..=3), ["5", "5", "5", "5"]);
    assert_eq!(column(&wb, 7, 0..=3), ["NOV", "DEC", "JAN", "FEB"]);
}

#[test]
fn filling_dates_right_and_up() {
    let mut wb = build(&[("A1", "2024-02-27"), ("C5", "10"), ("C6", "20")]);
    wb.fill(0, (0, 0, 0, 0), (0, 0, 0, 3));
    assert_eq!(
        (0..=3)
            .map(|c| wb.display_text(0, 0, c))
            .collect::<Vec<_>>(),
        ["2024-02-27", "2024-02-28", "2024-02-29", "2024-03-01"]
    );
    // Dragging upwards runs the sequence backwards.
    wb.fill(0, (4, 2, 5, 2), (1, 2, 5, 2));
    assert_eq!(column(&wb, 2, 1..=5), ["-20", "-10", "0", "10", "20"]);
}

#[test]
fn sorting_rows() {
    let mut wb = build(&[
        ("A1", "pear"),
        ("B1", "3"),
        ("C1", "=B1*2"),
        ("A2", "apple"),
        ("B2", "1"),
        ("C2", "=B2*2"),
        ("A3", "fig"),
        ("B3", "2"),
        ("C3", "=B3*2"),
        ("A4", "kiwi"),
        ("C4", "=B4*2"),
    ]);
    wb.sort_rows(0, (0, 0, 3, 2), 1, true);
    wb.recalc();
    assert_eq!(
        column(&wb, 0, 0..=3),
        ["apple", "fig", "pear", "kiwi"],
        "blank key goes last"
    );
    assert_eq!(
        column(&wb, 2, 0..=3),
        ["2", "4", "6", "0"],
        "formulas follow their rows"
    );
    assert_eq!(formula(&wb, "C1"), "=B1*2");
    wb.sort_rows(0, (0, 0, 3, 2), 0, false);
    wb.recalc();
    assert_eq!(column(&wb, 0, 0..=3), ["pear", "kiwi", "fig", "apple"]);
    assert_eq!(column(&wb, 1, 0..=3), ["3", "", "2", "1"]);
    assert!(wb.undo());
    assert_eq!(column(&wb, 0, 0..=3), ["apple", "fig", "pear", "kiwi"]);
}

#[test]
fn clipboard_text() {
    let mut wb = build(&[
        ("A1", "1"),
        ("B1", "two"),
        ("A2", "=A1+1"),
        ("B2", "say \"hi\""),
    ]);
    assert_eq!(
        wb.to_tsv(0, (0, 0, 1, 1)),
        "1\ttwo\n2\t\"say \"\"hi\"\"\"\n"
    );
    let written = wb.paste_text(
        0,
        5,
        0,
        "10\t=A6*2\ttext\r\n2024-01-15\t\"multi\nline\"\t50%\r\n",
    );
    wb.recalc();
    assert_eq!(written, (5, 0, 6, 2));
    assert_eq!(value(&wb, "A6"), Value::Number(10.0));
    assert_eq!(value(&wb, "B6"), Value::Number(20.0));
    assert_eq!(value(&wb, "C6"), Value::text("text"));
    assert_eq!(wb.display_text(0, 6, 0), "2024-01-15");
    assert_eq!(value(&wb, "B7"), Value::text("multi\nline"));
    assert_eq!(value(&wb, "C7"), Value::Number(0.5));
    // Text that looks like a broken formula is kept as text rather than rejected.
    wb.paste_text(0, 9, 0, "=1+");
    assert_eq!(value(&wb, "A10"), Value::text("=1+"));
}
