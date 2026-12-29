//! End-to-end tests of the workbook: editing, recalculation, spilling,
//! circular references, structural edits and undo.

use calx_core::{ErrorKind, Value, Workbook};

/// Sets cells from `("A1", "text")` pairs and recalculates.
fn build(cells: &[(&str, &str)]) -> Workbook {
    let mut wb = Workbook::new();
    set(&mut wb, cells);
    wb
}

fn set(wb: &mut Workbook, cells: &[(&str, &str)]) {
    for (addr, input) in cells {
        let (row, col) = calx_core::parse_cell(addr).unwrap();
        wb.set_input(0, row, col, input)
            .unwrap_or_else(|e| panic!("{addr} {input}: {e}"));
    }
    wb.recalc();
}

fn get(wb: &Workbook, addr: &str) -> Value {
    let (row, col) = calx_core::parse_cell(addr).unwrap();
    wb.value(0, row, col).clone()
}

fn num(wb: &Workbook, addr: &str) -> f64 {
    match get(wb, addr) {
        Value::Number(n) => n,
        other => panic!("{addr} holds {other:?}, not a number"),
    }
}

fn err(k: ErrorKind) -> Value {
    Value::Error(k)
}

#[test]
fn recalculates_what_an_edit_affects() {
    let mut wb = build(&[
        ("A1", "10"),
        ("A2", "20"),
        ("A3", "=A1+A2"),
        ("B1", "=A3*2"),
        ("C1", "=1+1"),
    ]);
    assert_eq!(num(&wb, "A3"), 30.0);
    assert_eq!(num(&wb, "B1"), 60.0);
    set(&mut wb, &[("A1", "5")]);
    assert_eq!(num(&wb, "A3"), 25.0);
    assert_eq!(num(&wb, "B1"), 50.0);
    // Only A3 and B1 are downstream of A1; C1 is left alone.
    assert_eq!(wb.stats().dirty, 2);
    assert!(!wb.stats().full);
}

#[test]
fn order_of_entry_does_not_matter() {
    // Each formula is entered before the cells it reads.
    let wb = build(&[
        ("A1", "=A2+1"),
        ("A2", "=A3+1"),
        ("A3", "=A4+1"),
        ("A4", "1"),
    ]);
    assert_eq!(num(&wb, "A1"), 4.0);
}

#[test]
fn long_chains_do_not_recurse() {
    let mut wb = Workbook::new();
    let n = 20_000u32;
    // Row r depends on row r+1, so a naive evaluator would recurse n deep.
    for r in 0..n - 1 {
        wb.set_input(0, r, 0, &format!("=A{}+1", r + 2)).unwrap();
    }
    wb.set_input(0, n - 1, 0, "1").unwrap();
    wb.recalc();
    assert_eq!(wb.value(0, 0, 0), &Value::Number(n as f64));
    wb.set_input(0, n - 1, 0, "101").unwrap();
    wb.recalc();
    assert_eq!(wb.value(0, 0, 0), &Value::Number(n as f64 + 100.0));
}

#[test]
fn circular_references_are_reported() {
    let mut wb = build(&[
        ("A1", "=B1+1"),
        ("B1", "=C1+1"),
        ("C1", "=A1+1"),
        ("D1", "=A1*2"),
        ("E1", "=5"),
    ]);
    for cell in ["A1", "B1", "C1"] {
        assert_eq!(get(&wb, cell), err(ErrorKind::Circ), "{cell}");
    }
    // A cell that reads the cycle inherits the error; an unrelated one does not.
    assert_eq!(get(&wb, "D1"), err(ErrorKind::Circ));
    assert_eq!(num(&wb, "E1"), 5.0);
    // Breaking the cycle heals everything.
    set(&mut wb, &[("C1", "1")]);
    assert_eq!(num(&wb, "A1"), 3.0);
    assert_eq!(num(&wb, "D1"), 6.0);
}

#[test]
fn a_cell_that_reads_itself_is_circular() {
    let wb = build(&[("A1", "=A1+1"), ("B1", "=SUM(B1:B3)")]);
    assert_eq!(get(&wb, "A1"), err(ErrorKind::Circ));
    assert_eq!(get(&wb, "B1"), err(ErrorKind::Circ));
}

#[test]
fn empty_cells_and_types() {
    let wb = build(&[
        ("A1", "=B1"),
        ("A2", "=B1&\"x\""),
        ("A3", "=B1+1"),
        ("A4", "=\"3\"+4"),
        ("A5", "=\"abc\"+1"),
        ("A6", "=1/0"),
        ("A7", "=TRUE+1"),
        ("A8", "=1=1"),
        ("A9", "=\"a\"=\"A\""),
        ("A10", "=1<\"a\""),
        ("A11", "=\"z\"<TRUE"),
        ("A12", "=0.1+0.2=0.3"),
        ("A13", "=0.1+0.2-0.3"),
        ("A14", "=-2^2"),
        ("A15", "=2^3^2"),
        ("A16", "=50%"),
        ("A17", "=1&2"),
        ("A18", "=IF(B1=\"\",\"blank\",\"filled\")"),
        ("A19", "=IF(B1=0,\"zero\",\"nonzero\")"),
    ]);
    assert_eq!(num(&wb, "A1"), 0.0);
    assert_eq!(get(&wb, "A2"), Value::text("x"));
    assert_eq!(num(&wb, "A3"), 1.0);
    assert_eq!(num(&wb, "A4"), 7.0);
    assert_eq!(get(&wb, "A5"), err(ErrorKind::Value));
    assert_eq!(get(&wb, "A6"), err(ErrorKind::Div0));
    assert_eq!(num(&wb, "A7"), 2.0);
    assert_eq!(get(&wb, "A8"), Value::Bool(true));
    assert_eq!(get(&wb, "A9"), Value::Bool(true));
    assert_eq!(get(&wb, "A10"), Value::Bool(true));
    assert_eq!(get(&wb, "A11"), Value::Bool(true));
    assert_eq!(get(&wb, "A12"), Value::Bool(true));
    assert_eq!(num(&wb, "A13"), 0.0);
    assert_eq!(num(&wb, "A14"), 4.0);
    assert_eq!(num(&wb, "A15"), 64.0);
    assert_eq!(num(&wb, "A16"), 0.5);
    assert_eq!(get(&wb, "A17"), Value::text("12"));
    assert_eq!(get(&wb, "A18"), Value::text("blank"));
    assert_eq!(get(&wb, "A19"), Value::text("zero"));
}

#[test]
fn aggregates_follow_spreadsheet_rules() {
    let wb = build(&[
        ("A1", "1"),
        ("A2", "2"),
        ("A3", "'3"),
        ("A4", "TRUE"),
        ("A5", "text"),
        ("B1", "=SUM(A1:A6)"),
        ("B2", "=SUM(A1:A2,\"3\",TRUE)"),
        ("B3", "=COUNT(A1:A6)"),
        ("B4", "=COUNTA(A1:A6)"),
        ("B5", "=AVERAGE(A1:A6)"),
        ("B6", "=MAX(A1:A6)"),
        ("B7", "=COUNTBLANK(A1:A6)"),
        ("B8", "=SUM(A:A)"),
        ("B9", "=AVERAGEA(A1:A5)"),
        ("B10", "=SUM(\"x\")"),
        ("B11", "=PRODUCT(A1:A2,4)"),
        ("B12", "=MIN(C1:C5)"),
    ]);
    assert_eq!(num(&wb, "B1"), 3.0);
    assert_eq!(num(&wb, "B2"), 7.0);
    assert_eq!(num(&wb, "B3"), 2.0);
    assert_eq!(num(&wb, "B4"), 5.0);
    assert_eq!(num(&wb, "B5"), 1.5);
    assert_eq!(num(&wb, "B6"), 2.0);
    assert_eq!(num(&wb, "B7"), 1.0);
    assert_eq!(num(&wb, "B8"), 3.0);
    assert_eq!(num(&wb, "B9"), 0.8);
    assert_eq!(get(&wb, "B10"), err(ErrorKind::Value));
    assert_eq!(num(&wb, "B11"), 8.0);
    assert_eq!(num(&wb, "B12"), 0.0);
}

#[test]
fn conditional_aggregates() {
    let wb = build(&[
        ("A1", "apple"),
        ("B1", "10"),
        ("A2", "pear"),
        ("B2", "20"),
        ("A3", "apple"),
        ("B3", "30"),
        ("A4", "plum"),
        ("B4", "40"),
        ("D1", "=SUMIF(A1:A4,\"apple\",B1:B4)"),
        ("D2", "=SUMIF(B1:B4,\">15\")"),
        ("D3", "=COUNTIF(A1:A4,\"p*\")"),
        ("D4", "=COUNTIF(B1:B4,\">=20\")"),
        ("D5", "=SUMIFS(B1:B4,A1:A4,\"apple\",B1:B4,\">10\")"),
        ("D6", "=AVERAGEIF(A1:A4,\"<>apple\",B1:B4)"),
        ("D7", "=COUNTIFS(A1:A4,\"apple\",B1:B4,\"<25\")"),
        ("D8", "=MAXIFS(B1:B4,A1:A4,\"p*\")"),
        ("D9", "=MINIFS(B1:B4,A1:A4,\"p*\")"),
        ("D10", "=SUMIF(A:A,\"apple\",B:B)"),
        ("D11", "=COUNTIF(B1:B4,20)"),
        ("D12", "=SUMPRODUCT((A1:A4=\"apple\")*B1:B4)"),
        ("D13", "=SUM(IF(A1:A4=\"apple\",B1:B4,0))"),
    ]);
    assert_eq!(num(&wb, "D1"), 40.0);
    assert_eq!(num(&wb, "D2"), 90.0);
    assert_eq!(num(&wb, "D3"), 2.0);
    assert_eq!(num(&wb, "D4"), 3.0);
    assert_eq!(num(&wb, "D5"), 30.0);
    assert_eq!(num(&wb, "D6"), 30.0);
    assert_eq!(num(&wb, "D7"), 1.0);
    assert_eq!(num(&wb, "D8"), 40.0);
    assert_eq!(num(&wb, "D9"), 20.0);
    assert_eq!(num(&wb, "D10"), 40.0);
    assert_eq!(num(&wb, "D11"), 1.0);
    assert_eq!(num(&wb, "D12"), 40.0);
    assert_eq!(num(&wb, "D13"), 40.0);
}

#[test]
fn conditional_aggregates_require_the_target_to_match_the_criteria_shape() {
    let mut wb = build(&[
        ("A1", "done"),
        ("A2", "done"),
        ("A3", "done"),
        ("B1", "20"),
        ("B2", "30"),
        ("B3", "150"),
        ("C1", "done"),
        ("D1", "done"),
        ("E1", "done"),
    ]);
    for name in ["SUMIFS", "AVERAGEIFS", "MINIFS", "MAXIFS"] {
        for ranges in ["B1:B3,A1:A2", "B1:B2,A1:A3", "B1:B3,C1:E1", "B1:B30,A1:A20"] {
            let formula = format!(r#"={name}({ranges},"done")"#);
            set(&mut wb, &[("H1", &formula)]);
            assert_eq!(get(&wb, "H1"), err(ErrorKind::Value), "{formula}");
        }
    }
    // Only the shape must match. The ranges can start on different rows.
    set(&mut wb, &[("H1", r#"=SUMIFS(B2:B3,A1:A2,"done")"#)]);
    assert_eq!(num(&wb, "H1"), 180.0);
    // The single-condition functions allow a differently sized target.
    set(&mut wb, &[("H1", r#"=SUMIF(A1:A2,"done",B1:B3)"#)]);
    assert_eq!(num(&wb, "H1"), 50.0);
    set(&mut wb, &[("H1", r#"=AVERAGEIF(A1:A2,"done",B1:B3)"#)]);
    assert_eq!(num(&wb, "H1"), 25.0);
}

#[test]
fn single_condition_targets_start_at_the_top_left_and_follow_edits() {
    let mut wb = build(&[
        ("A1", "done"),
        ("A2", "done"),
        ("A3", "done"),
        ("B1", "20"),
        ("B2", "30"),
        ("B3", "150"),
        ("C1", r#"=SUMIF(A1:A3,"done",B1)"#),
        ("C2", r#"=AVERAGEIF(A1:A3,"done",B1:B2)"#),
        ("C3", "=C1-C2"),
        ("C4", r#"=SUMIF(A1:A3,"done",INDEX(B1:B2,1))"#),
    ]);
    assert_eq!(num(&wb, "C1"), 200.0);
    assert_eq!(num(&wb, "C2"), 200.0 / 3.0);
    set(&mut wb, &[("B3", "100")]);
    assert_eq!(num(&wb, "C1"), 150.0);
    assert_eq!(num(&wb, "C2"), 50.0);
    assert_eq!(num(&wb, "C3"), 100.0);
    assert_eq!(num(&wb, "C4"), 150.0);
}

#[test]
fn single_condition_targets_extend_across_columns_in_filled_down_formulas() {
    let mut wb = Workbook::new();
    wb.set_group_min(4);
    set(
        &mut wb,
        &[("A1", "1"), ("B1", "1"), ("A2", "3"), ("B2", "5")],
    );
    for row in 1..=16 {
        let key = format!("C{row}");
        let result = format!("D{row}");
        let formula = format!("=SUMIF($A$1:$B$1,{key},$A$2)");
        set(&mut wb, &[(&key, "1"), (&result, &formula)]);
    }
    assert_eq!(num(&wb, "D16"), 8.0);
    set(&mut wb, &[("B2", "9")]);
    assert_eq!(num(&wb, "D16"), 12.0);
}

#[test]
fn blank_criteria_cover_values_past_the_other_sheets_last_used_row() {
    let mut wb = Workbook::new();
    wb.add_sheet("Conditions").unwrap();
    set(
        &mut wb,
        &[
            ("B1", "20"),
            ("B2", "30"),
            ("B3", "150"),
            ("C1", r#"=SUMIF(Conditions!A1:A3,"",B1)"#),
            ("C2", r#"=SUMIFS(B1:B3,Conditions!A1:A3,"")"#),
            ("C3", r#"=COUNTIF(Conditions!A1:A3,"")"#),
        ],
    );
    assert_eq!(num(&wb, "C3"), 3.0);
    assert_eq!(num(&wb, "C1"), 200.0);
    assert_eq!(num(&wb, "C2"), 200.0);
    wb.set_input(1, 0, 0, "closed").unwrap();
    wb.recalc();
    assert_eq!(num(&wb, "C1"), 180.0);
    assert_eq!(num(&wb, "C2"), 180.0);
}

#[test]
fn array_arithmetic_spills() {
    let mut wb = build(&[
        ("A1", "1"),
        ("A2", "2"),
        ("A3", "3"),
        ("C1", "=A1:A3*10"),
        ("E1", "=SUM(C1:C3)"),
        ("E2", "=C3+1"),
    ]);
    assert_eq!(num(&wb, "C1"), 10.0);
    assert_eq!(num(&wb, "C2"), 20.0);
    assert_eq!(num(&wb, "C3"), 30.0);
    assert_eq!(num(&wb, "E1"), 60.0);
    assert_eq!(num(&wb, "E2"), 31.0);
    // Spilled cells follow their source.
    set(&mut wb, &[("A3", "5")]);
    assert_eq!(num(&wb, "C3"), 50.0);
    assert_eq!(num(&wb, "E1"), 80.0);
    assert_eq!(num(&wb, "E2"), 51.0);
    // Spilled cells are not editable content.
    assert_eq!(wb.input_text(0, 1, 2), "");
    assert!(wb.cell(0, 1, 2).unwrap().is_spilled());
}

#[test]
fn a_blocked_spill_reports_and_recovers() {
    let mut wb = build(&[
        ("A1", "1"),
        ("A2", "2"),
        ("A3", "3"),
        ("C2", "in the way"),
        ("C1", "=A1:A3*10"),
        ("D1", "=C3"),
    ]);
    assert_eq!(get(&wb, "C1"), err(ErrorKind::Spill));
    assert_eq!(get(&wb, "C2"), Value::text("in the way"));
    assert_eq!(get(&wb, "C3"), Value::Empty);
    assert_eq!(num(&wb, "D1"), 0.0);
    // Clearing the obstacle lets the array through.
    set(&mut wb, &[("C2", "")]);
    assert_eq!(num(&wb, "C1"), 10.0);
    assert_eq!(num(&wb, "C2"), 20.0);
    assert_eq!(num(&wb, "D1"), 30.0);
    // Typing over a spilled cell blocks it again.
    set(&mut wb, &[("C3", "x")]);
    assert_eq!(get(&wb, "C1"), err(ErrorKind::Spill));
    assert_eq!(get(&wb, "C2"), Value::Empty);
    assert_eq!(get(&wb, "D1"), Value::text("x"));
}

#[test]
fn a_spill_that_shrinks_cleans_up() {
    let mut wb = build(&[
        ("A1", "3"),
        ("C1", "=IF(A1>2,{1;2;3},{9})"),
        ("D1", "=SUM(C1:C5)"),
    ]);
    assert_eq!(num(&wb, "D1"), 6.0);
    set(&mut wb, &[("A1", "1")]);
    assert_eq!(num(&wb, "C1"), 9.0);
    assert_eq!(get(&wb, "C2"), Value::Empty);
    assert_eq!(get(&wb, "C3"), Value::Empty);
    assert_eq!(num(&wb, "D1"), 9.0);
    // Deleting the formula removes what is left of the spill too.
    set(&mut wb, &[("A1", "3")]);
    assert_eq!(num(&wb, "C3"), 3.0);
    set(&mut wb, &[("C1", "")]);
    assert_eq!(get(&wb, "C2"), Value::Empty);
    assert_eq!(num(&wb, "D1"), 0.0);
}

#[test]
fn cross_sheet_references() {
    let mut wb = Workbook::new();
    wb.add_sheet("Data").unwrap();
    wb.add_sheet("My Sheet").unwrap();
    wb.set_input(1, 0, 0, "7").unwrap();
    wb.set_input(2, 0, 0, "5").unwrap();
    wb.set_input(0, 0, 0, "=Data!A1*2").unwrap();
    wb.set_input(0, 1, 0, "='My Sheet'!A1+Data!A1").unwrap();
    wb.set_input(0, 2, 0, "=SUM(Data!A1:A3)").unwrap();
    wb.recalc();
    assert_eq!(wb.value(0, 0, 0), &Value::Number(14.0));
    assert_eq!(wb.value(0, 1, 0), &Value::Number(12.0));
    wb.set_input(1, 0, 0, "10").unwrap();
    wb.recalc();
    assert_eq!(wb.value(0, 0, 0), &Value::Number(20.0));
    assert_eq!(wb.value(0, 2, 0), &Value::Number(10.0));
    // Renaming a sheet rewrites the formulas that mention it.
    wb.rename_sheet(1, "Numbers").unwrap();
    assert_eq!(wb.formula_text(0, 0, 0).unwrap(), "=Numbers!A1*2");
    wb.recalc();
    assert_eq!(wb.value(0, 0, 0), &Value::Number(20.0));
    // Removing it leaves #REF! behind.
    wb.remove_sheet(1).unwrap();
    wb.recalc();
    assert_eq!(wb.value(0, 0, 0), &Value::Error(ErrorKind::Ref));
    assert_eq!(wb.formula_text(0, 0, 0).unwrap(), "=#REF!*2");
    // And undo brings it back.
    assert!(wb.undo());
    assert_eq!(wb.value(0, 0, 0), &Value::Number(20.0));
    assert_eq!(wb.formula_text(0, 0, 0).unwrap(), "=Numbers!A1*2");
}

#[test]
fn a_reference_to_a_sheet_added_later_resolves() {
    let mut wb = Workbook::new();
    wb.set_input(0, 0, 0, "=Later!A1+1").unwrap();
    wb.recalc();
    assert_eq!(wb.value(0, 0, 0), &Value::Error(ErrorKind::Ref));
    let i = wb.add_sheet("Later").unwrap();
    wb.set_input(i, 0, 0, "41").unwrap();
    wb.recalc();
    assert_eq!(wb.value(0, 0, 0), &Value::Number(42.0));
}

#[test]
fn inserting_and_deleting_rows_moves_references() {
    let mut wb = build(&[
        ("A1", "1"),
        ("A2", "2"),
        ("A3", "3"),
        ("B1", "=SUM(A1:A3)"),
        ("B2", "=A3*10"),
        ("B3", "=$A$2"),
    ]);
    wb.insert_rows(0, 1, 2).unwrap(); // two new rows above row 2
    wb.recalc();
    assert_eq!(wb.formula_text(0, 0, 1).unwrap(), "=SUM(A1:A5)");
    assert_eq!(wb.formula_text(0, 3, 1).unwrap(), "=A5*10");
    assert_eq!(wb.formula_text(0, 4, 1).unwrap(), "=$A$4");
    assert_eq!(num(&wb, "B1"), 6.0);
    assert_eq!(num(&wb, "B4"), 30.0);
    wb.delete_rows(0, 1, 2).unwrap();
    wb.recalc();
    assert_eq!(wb.formula_text(0, 0, 1).unwrap(), "=SUM(A1:A3)");
    assert_eq!(num(&wb, "B2"), 30.0);
    // Deleting a referenced row leaves #REF!; deleting part of a range shrinks it.
    wb.delete_rows(0, 2, 1).unwrap();
    wb.recalc();
    assert_eq!(wb.formula_text(0, 0, 1).unwrap(), "=SUM(A1:A2)");
    assert_eq!(wb.formula_text(0, 1, 1).unwrap(), "=#REF!*10");
    assert_eq!(get(&wb, "B2"), err(ErrorKind::Ref));
    assert_eq!(num(&wb, "B1"), 3.0);
    // Undo restores the row and the formulas exactly.
    assert!(wb.undo());
    assert_eq!(wb.formula_text(0, 1, 1).unwrap(), "=A3*10");
    assert_eq!(num(&wb, "B2"), 30.0);
}

#[test]
fn inserting_and_deleting_columns_moves_references() {
    let mut wb = build(&[
        ("A1", "1"),
        ("B1", "2"),
        ("C1", "3"),
        ("D1", "=SUM(A1:C1)"),
        ("D2", "=B1"),
        ("D3", "=SUM(A:C)"),
    ]);
    wb.insert_cols(0, 1, 1).unwrap();
    wb.recalc();
    assert_eq!(wb.formula_text(0, 0, 4).unwrap(), "=SUM(A1:D1)");
    assert_eq!(wb.formula_text(0, 1, 4).unwrap(), "=C1");
    assert_eq!(wb.formula_text(0, 2, 4).unwrap(), "=SUM(A:D)");
    assert_eq!(num(&wb, "E1"), 6.0);
    wb.delete_cols(0, 2, 1).unwrap(); // removes the old column B
    wb.recalc();
    assert_eq!(wb.formula_text(0, 0, 3).unwrap(), "=SUM(A1:C1)");
    assert_eq!(wb.formula_text(0, 1, 3).unwrap(), "=#REF!");
    assert_eq!(num(&wb, "D1"), 4.0);
}

#[test]
fn undo_and_redo() {
    let mut wb = build(&[("A1", "1"), ("B1", "=A1*2")]);
    set(&mut wb, &[("A1", "5")]);
    assert_eq!(num(&wb, "B1"), 10.0);
    assert!(wb.undo());
    assert_eq!(num(&wb, "A1"), 1.0);
    assert_eq!(num(&wb, "B1"), 2.0);
    assert!(wb.redo());
    assert_eq!(num(&wb, "B1"), 10.0);
    // A group of edits undoes as one step.
    wb.begin_group();
    wb.set_input(0, 0, 0, "100").unwrap();
    wb.set_input(0, 1, 0, "200").unwrap();
    wb.end_group();
    wb.recalc();
    assert_eq!(num(&wb, "B1"), 200.0);
    assert!(wb.undo());
    assert_eq!(num(&wb, "A1"), 5.0);
    assert_eq!(get(&wb, "A2"), Value::Empty);
    // Undoing a formula edit restores the old formula.
    set(&mut wb, &[("B1", "=A1+1")]);
    assert_eq!(num(&wb, "B1"), 6.0);
    assert!(wb.undo());
    assert_eq!(wb.formula_text(0, 0, 1).unwrap(), "=A1*2");
    assert_eq!(num(&wb, "B1"), 10.0);
    // A new edit clears the redo stack.
    set(&mut wb, &[("A1", "7")]);
    assert!(!wb.can_redo());
}

#[test]
fn what_you_type_is_what_you_get_back() {
    let mut wb = Workbook::new();
    let cases = [
        ("42", "42"),
        ("3.50", "3.5"),
        ("hello", "hello"),
        ("'123", "'123"),
        ("TRUE", "TRUE"),
        ("=sum(a1:a2)", "=SUM(A1:A2)"),
        ("2024-02-29", "2024-02-29"),
        ("50%", "50%"),
        ("1/2", "1/2"),
        ("MARCH1", "MARCH1"),
        ("'=not a formula", "'=not a formula"),
    ];
    for (i, (typed, shown)) in cases.iter().enumerate() {
        wb.set_input(0, i as u32, 0, typed).unwrap();
        assert_eq!(&wb.input_text(0, i as u32, 0), shown, "typed {typed:?}");
    }
    wb.recalc();
    assert_eq!(wb.value(0, 8, 0), &Value::text("1/2"), "1/2 must stay text");
    assert_eq!(wb.value(0, 9, 0), &Value::text("MARCH1"));
    assert_eq!(wb.display_text(0, 4, 0), "TRUE");
    assert_eq!(wb.display_text(0, 6, 0), "2024-02-29");
    assert_eq!(wb.value(0, 6, 0), &Value::Number(45_351.0));
    assert_eq!(wb.display_text(0, 7, 0), "50%");
    assert_eq!(wb.value(0, 7, 0), &Value::Number(0.5));
}

#[test]
fn parse_errors_explain_themselves() {
    let mut wb = Workbook::new();
    let e = wb.set_input(0, 0, 0, "=SUM(1,2").unwrap_err();
    assert!(e.message.contains("SUM"), "{}", e.message);
    let e = wb.set_input(0, 0, 0, "=1+").unwrap_err();
    assert!(!e.message.is_empty());
    // A failed entry leaves the cell untouched.
    assert_eq!(wb.value(0, 0, 0), &Value::Empty);
    // Unknown functions are accepted and evaluate to #NAME?.
    wb.set_input(0, 0, 0, "=NOSUCHFUNCTION(1)").unwrap();
    wb.recalc();
    assert_eq!(wb.value(0, 0, 0), &Value::Error(ErrorKind::Name));
}

#[test]
fn defined_names() {
    let mut wb = build(&[
        ("A1", "0.2"),
        ("B1", "100"),
        ("B2", "=B1*Rate"),
        ("B3", "=SUM(Prices)"),
    ]);
    assert_eq!(get(&wb, "B2"), err(ErrorKind::Name));
    wb.define_name("Rate", "Sheet1!$A$1").unwrap();
    wb.define_name("Prices", "Sheet1!$B$1:$B$2").unwrap();
    wb.recalc();
    assert_eq!(num(&wb, "B2"), 20.0);
    assert_eq!(num(&wb, "B3"), 120.0);
    // Names are dependencies like any other reference.
    set(&mut wb, &[("A1", "0.5")]);
    assert_eq!(num(&wb, "B2"), 50.0);
    assert_eq!(num(&wb, "B3"), 150.0);
}

#[test]
fn volatile_functions_recalculate_every_time() {
    let mut wb = Workbook::new();
    wb.seed_random(7);
    wb.set_input(0, 0, 0, "=RAND()").unwrap();
    wb.set_input(0, 0, 1, "=A1*2").unwrap();
    wb.recalc();
    let first = wb.value(0, 0, 0).clone();
    wb.set_input(0, 5, 5, "unrelated").unwrap();
    wb.recalc();
    let second = wb.value(0, 0, 0).clone();
    assert_ne!(first, second);
    let (a, b) = (
        second.as_number().unwrap(),
        wb.value(0, 0, 1).as_number().unwrap(),
    );
    assert_eq!(b, a * 2.0);
    assert!((0.0..1.0).contains(&a));
}

#[test]
fn clearing_and_styles() {
    let mut wb = build(&[("A1", "1"), ("A2", "2"), ("B1", "=SUM(A1:A2)")]);
    wb.update_styles(0, (0, 0, 1, 0), &|s| s.bold = true);
    assert!(wb.style(0, 0, 0).bold);
    wb.clear(0, (0, 0, 1, 0), true, false);
    wb.recalc();
    assert_eq!(num(&wb, "B1"), 0.0);
    assert!(
        wb.style(0, 0, 0).bold,
        "clearing contents keeps the formatting"
    );
    wb.clear(0, (0, 0, 1, 0), false, true);
    assert!(!wb.style(0, 0, 0).bold);
    assert!(wb.undo());
    assert!(wb.style(0, 0, 0).bold);
    assert!(wb.undo());
    wb.recalc();
    assert_eq!(num(&wb, "B1"), 3.0);
}

#[test]
fn large_ranges_are_tracked_as_one_dependency() {
    let mut wb = Workbook::new();
    for r in 0..5_000u32 {
        wb.set_value(0, r, 0, Value::Number(1.0));
    }
    wb.set_input(0, 0, 2, "=SUM(A1:A5000)").unwrap();
    wb.set_input(0, 1, 2, "=SUM(A:A)").unwrap();
    wb.set_input(0, 2, 2, "=C1+C2").unwrap();
    wb.recalc();
    assert_eq!(wb.value(0, 2, 2), &Value::Number(10_000.0));
    wb.set_value(0, 4_999, 0, Value::Number(11.0));
    wb.recalc();
    assert_eq!(wb.stats().dirty, 3);
    assert_eq!(wb.value(0, 2, 2), &Value::Number(10_020.0));
}
