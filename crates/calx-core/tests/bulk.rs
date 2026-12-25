//! Filled-down formulas are recalculated in bulk (see `bulk.rs`). These
//! tests hold that to its promise: a workbook recalculated in bulk shows,
//! cell for cell and bit for bit, what the same workbook shows when every
//! formula is evaluated on its own.

use calx_core::{ErrorKind, Value, Workbook};

/// A small deterministic generator, so that a failure can be reproduced.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

const WORDS: [&str; 12] = [
    "north", "South", "east", "WEST", "north", "apple", "Apple", "pear", "12", "m", "", "zebra",
];

/// A value of the kind people type into a sheet: mostly numbers, with the
/// odd blank, text, TRUE/FALSE and error among them.
fn any_value(rng: &mut Rng) -> Value {
    match rng.below(20) {
        0 => Value::Empty,
        1 => Value::text(WORDS[rng.below(12) as usize]),
        2 => Value::Bool(rng.below(2) == 0),
        3 => Value::Error(if rng.below(2) == 0 {
            ErrorKind::NA
        } else {
            ErrorKind::Div0
        }),
        4 => Value::Number(0.0),
        5 => Value::Number(-(rng.below(500) as f64) / 4.0),
        6 => Value::Number(rng.below(1000) as f64 * 0.1 + 0.2),
        _ => Value::Number(rng.below(40) as f64),
    }
}

fn number(rng: &mut Rng) -> Value {
    match rng.below(12) {
        0 => Value::Number(0.0),
        1 => Value::Number(rng.below(100) as f64 / 3.0),
        _ => Value::Number(rng.below(60) as f64 + 1.0),
    }
}

/// Four columns of inputs: A mixed, B numbers, C mostly text, D TRUE/FALSE and blanks.
fn inputs(rng: &mut Rng, rows: u32) -> Vec<[Value; 4]> {
    (0..rows)
        .map(|_| {
            [
                any_value(rng),
                number(rng),
                match rng.below(8) {
                    0 => Value::Number(rng.below(20) as f64),
                    1 => Value::Empty,
                    _ => Value::text(WORDS[rng.below(12) as usize]),
                },
                match rng.below(4) {
                    0 => Value::Empty,
                    1 => Value::text("x"),
                    _ => Value::Bool(rng.below(2) == 0),
                },
            ]
        })
        .collect()
}

/// A formula for row `row` (counting from 1) made from a template in which
/// `{r}` stands for the row, `{p}` for the row above and `{n}` for the row below.
fn formula(template: &str, row: u32) -> String {
    template
        .replace("{r}", &row.to_string())
        .replace("{p}", &(row - 1).to_string())
        .replace("{n}", &(row + 1).to_string())
}

/// Formulas that read their own row. Every one of them may be filled down
/// from the first row.
const ROW_FORMULAS: &[&str] = &[
    "=A{r}*B{r}",
    "=A{r}+B{r}-C{r}",
    "=A{r}/B{r}",
    "=B{r}^2",
    "=B{r}^0.5-A{r}",
    "=-A{r}",
    "=+A{r}",
    "=A{r}%",
    "=A{r}",
    "=C{r}",
    "=A{r}&B{r}",
    "=A{r}&\"-\"&C{r}&D{r}",
    "=B{r}/3&\" \"&C{r}",
    "=ROUND(B{r}/3,2)&\" \"&C{r}",
    "=IF(A{r}>B{r},A{r},B{r})",
    "=IF(B{r}>10,\"big\",\"small\")",
    "=IF(D{r},1,2)",
    "=IF(B{r}>5,B{r})",
    "=IF(B{r}>5,,7)",
    "=IF(B{r}>30,B{r}*0.9,B{r})",
    "=IF(B{r}=0,0,A{r}/B{r})",
    "=IF(A{r}=\"\",\"empty\",A{r})",
    "=IFERROR(A{r}/B{r},-1)",
    "=IFERROR(A{r},\"bad\")",
    "=IFNA(A{r},0)",
    "=ROUND(B{r}/3,2)",
    "=ROUND(A{r}*B{r},0)",
    "=ROUND(B{r}*7.123,-1)",
    "=ROUND(B{r}/7,B{r})",
    "=ABS(A{r}-B{r})",
    "=MAX(A{r},B{r})",
    "=MIN(A{r},B{r},3)",
    "=MAX(0,B{r}-20)",
    "=SUM(A{r}:C{r})",
    "=SUM(A{r},C{r},1)",
    "=SUM(B{r}*2,3)",
    "=AVERAGE(A{r}:B{r})",
    "=COUNT(A{r}:D{r})",
    "=COUNTA(A{r}:D{r})",
    "=AND(B{r}>0,B{r}<30)",
    "=OR(B{r}>50,D{r})",
    "=AND(A{r},B{r})",
    "=NOT(B{r}>20)",
    "=A{r}=B{r}",
    "=A{r}<>C{r}",
    "=B{r}<=20",
    "=C{r}>=\"m\"",
    "=C{r}=\"NORTH\"",
    "=\"north\"=C{r}",
    "=LEN(C{r})",
    "=UPPER(C{r})&LOWER(C{r})",
    "=LEFT(C{r},2)",
    "=TEXT(B{r},\"0.00\")",
    "=TRIM(C{r})&\"!\"",
    "=EXACT(C{r},D{r})",
    "=MOD(B{r},3)",
    "=INT(B{r}/7)",
    "=SQRT(B{r})",
    "=--C{r}",
    "=B{r}*$B$1",
    "=B{r}+SUM($B$1:$B$10)",
    "=B{r}/$A$3",
    "=ISNUMBER(A{r})",
    "=ISBLANK(A{r})",
    "=ISERROR(A{r})",
    "=ISTEXT(C{r})",
    "=IF(ISNUMBER(A{r}),A{r}*2,0)",
    "=VLOOKUP(B{r},$B$1:$C$60,2,FALSE)",
    "=VLOOKUP(C{r},$C$1:$D$60,2,FALSE)",
    "=INDEX($B$1:$B$60,MATCH(C{r},$C$1:$C$60,0))",
    "=MATCH(B{r},$B$1:$B$60,0)",
    "=XLOOKUP(C{r},$C$1:$C$60,$B$1:$B$60,\"none\")",
    "=COUNTIF($C$1:$C$60,C{r})",
    "=COUNTIF($B$1:$B$60,\">\"&B{r})",
    "=SUMIF($C$1:$C$60,C{r},$B$1:$B$60)",
    "=SUMIFS($B$1:$B$60,$C$1:$C$60,C{r},$B$1:$B$60,\">5\")",
    "=AVERAGEIFS($B$1:$B$60,$C$1:$C$60,C{r})",
    "=SUMPRODUCT($B$1:$B$5,$B$6:$B$10)*B{r}",
    "=CHOOSE(2,A{r},B{r})",
    "=SWITCH(B{r},1,\"one\",2,\"two\",\"other\")",
    "=IFS(B{r}>30,\"high\",B{r}>10,\"mid\",TRUE,\"low\")",
    "=ROW()+B{r}",
    "=ROW(A{r})",
    "=RAND()*0+B{r}",
    "=B{r}*{1,2}",
    "=SUM(B{r}*{1,2,3})",
    "=A{r}:B{r}",
    "=Other!A{r}*2",
    "=Other!A{r}&C{r}",
    "=SUM(Other!A{r}:B{r})",
    "=CONCAT(A{r},C{r})",
    "=TEXTJOIN(\"|\",TRUE,A{r}:D{r})",
    "=B{r}>A{r}",
    "=1/0",
    "=5",
    "=$B$2*2",
    "=NA()",
];

/// Formulas that read other rows too. They start in the second row.
const ROW_SPAN_FORMULAS: &[&str] = &[
    "=B{r}+B{p}",
    "=B{r}-B{p}",
    "=SUM(B{p}:B{n})",
    "=AVERAGE(B{p}:B{r})",
    "=A{p}&A{r}",
    "=IF(B{r}>B{p},\"up\",\"down\")",
    "=MAX(B{p}:B{n})",
    // Running totals and other columns that build on their own earlier rows.
    "=F{p}+B{r}",
    "=B{r}+F{p}",
    "=F{p}-B{r}",
    "=B{r}-F{p}",
    "=F{p}*1.01",
    "=F{p}+A{r}",
    "=IF(B{r}>30,F{p}+1,F{p})",
    "=IF(D{r},F{p},B{r})",
    "=F{p}+1",
    "=LEFT(F{p}&C{r},9)",
    "=MAX(F{p},B{r})",
    "=IFERROR(F{p}+A{r},0)",
    "=ROUND(F{p}*1.07+B{r},2)",
    "=F{p}+G{p}",
    // Rows below, which a column cannot be filled from the top down.
    "=F{n}+1",
    "=B{n}*2",
];

/// A workbook with the inputs in A:D of `Sheet1`, a few numbers on a
/// second sheet, and bulk recalculation of runs of `group_min` rows.
fn workbook(rows: &[[Value; 4]], group_min: u32) -> Workbook {
    let mut wb = Workbook::new();
    wb.set_recording(false);
    wb.set_group_min(group_min);
    wb.add_sheet("Other").unwrap();
    for (r, row) in rows.iter().enumerate() {
        for (c, v) in row.iter().enumerate() {
            wb.set_value(0, r as u32, c as u32, v.clone());
        }
        wb.set_value(1, r as u32, 0, Value::Number((r % 7) as f64 + 0.5));
        wb.set_value(1, r as u32, 1, Value::Number((r % 5) as f64));
    }
    wb
}

fn same(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => x.to_bits() == y.to_bits(),
        _ => a == b,
    }
}

/// Fails unless both workbooks show the same thing in every cell.
fn assert_same(one: &Workbook, other: &Workbook, what: &str) {
    for s in 0..one.sheet_count() {
        let (r1, c1) = one.sheet(s).used_size();
        let (r2, c2) = other.sheet(s).used_size();
        for r in 0..r1.max(r2) {
            for c in 0..c1.max(c2) {
                let (a, b) = (one.value(s, r, c), other.value(s, r, c));
                assert!(
                    same(a, b),
                    "{what}: sheet {s} {}: {a:?} singly, {b:?} in bulk; formula {:?}",
                    calx_core::cell_name(r, c),
                    one.formula_text(s, r, c)
                );
                let arrays = |wb: &Workbook| {
                    wb.cell(s, r, c)
                        .and_then(|cell| cell.formula)
                        .map(|f| f.uses_arrays())
                };
                assert_eq!(
                    arrays(one),
                    arrays(other),
                    "{what}: {} is an array formula in one and not in the other",
                    calx_core::cell_name(r, c)
                );
            }
        }
    }
}

/// Fills one template down column F of both workbooks and compares.
fn check_template(template: &str, first_row: u32, rows: &[[Value; 4]], seed: u64) -> usize {
    let mut singly = workbook(rows, 0);
    let mut bulk = workbook(rows, 2);
    for wb in [&mut singly, &mut bulk] {
        if first_row > 1 {
            // Something for the second row to build on.
            wb.set_value(0, 0, 5, Value::Number(10.0));
            wb.set_value(0, 0, 6, Value::Number(1.5));
        }
        for row in first_row..=rows.len() as u32 - 1 {
            wb.set_input(0, row - 1, 5, &formula(template, row))
                .unwrap();
            wb.set_input(0, row - 1, 6, &formula("=B{r}*2", row))
                .unwrap();
        }
        wb.recalc();
    }
    assert_same(&singly, &bulk, template);
    // Change inputs here and there and compare again, a few times over.
    let mut rng = Rng(seed | 1);
    for round in 0..4 {
        for _ in 0..(1 + round * 5) {
            let (r, c) = (rng.below(rows.len() as u64) as u32, rng.below(4) as u32);
            let v = if c == 1 {
                number(&mut rng)
            } else {
                any_value(&mut rng)
            };
            singly.set_value(0, r, c, v.clone());
            bulk.set_value(0, r, c, v);
        }
        singly.recalc();
        bulk.recalc();
        assert_same(&singly, &bulk, template);
    }
    bulk.grouped_formulas()
}

#[test]
fn filled_down_formulas_give_what_single_cells_give() {
    let mut rng = Rng(0x5EED_CA1C);
    let rows = inputs(&mut rng, 70);
    let mut grouped = 0;
    for (i, template) in ROW_FORMULAS.iter().enumerate() {
        // Column G (`=B*2`) is always a group; the template is one more when it compiles.
        if check_template(template, 1, &rows, i as u64 + 1) > 70 {
            grouped += 1;
        }
    }
    for (i, template) in ROW_SPAN_FORMULAS.iter().enumerate() {
        if check_template(template, 2, &rows, i as u64 + 1000) > 70 {
            grouped += 1;
        }
    }
    // Most of the formulas above are ones the bulk engine takes on; if it
    // took on none, this test would be comparing the old way with itself.
    assert!(
        grouped > 80,
        "only {grouped} templates were recalculated in bulk"
    );
}

#[test]
fn long_columns_agree_too() {
    // Long enough to be split into blocks and spread over the cores.
    let mut rng = Rng(0xB16_B10C);
    let rows = inputs(&mut rng, 9000);
    for (first, template) in [
        (1, "=A{r}*B{r}"),
        (1, "=IF(B{r}>30,B{r}*0.9,B{r})"),
        (1, "=ROUND(B{r}/3,2)&\" \"&C{r}"),
        (2, "=F{p}+B{r}"),
        (2, "=IF(B{r}>30,F{p}+1,F{p})"),
        (1, "=VLOOKUP(C{r},$C$1:$D$60,2,FALSE)"),
        (1, "=SUMIFS($B$1:$B$9000,$C$1:$C$9000,C{r})"),
        (1, "=A{r}&\"-\"&C{r}&D{r}"),
    ] {
        check_template(template, first, &rows, 77);
    }
}

/// One edit, applied alike to both workbooks.
fn edit(rng: &mut Rng, rows: u32, books: &mut [Workbook; 2]) -> String {
    let kind = rng.below(100);
    let r = rng.below(rows as u64) as u32;
    if kind < 45 {
        let c = rng.below(4) as u32;
        let v = if c == 1 { number(rng) } else { any_value(rng) };
        for wb in books.iter_mut() {
            wb.set_value(0, r, c, v.clone());
        }
        format!("value in row {} column {c}", r + 1)
    } else if kind < 55 {
        // A formula column overwritten with a constant, somewhere in the middle of a group.
        let c = 5 + rng.below(6) as u32;
        for wb in books.iter_mut() {
            wb.set_value(0, r, c, Value::Number(3.25));
        }
        format!("constant over the formula in row {} column {c}", r + 1)
    } else if kind < 70 {
        // A formula put (back) into a formula column.
        let c = 5 + rng.below(6) as u32;
        let row = r.max(1) + 1;
        let text = formula(COLUMNS[(c - 5) as usize], row);
        for wb in books.iter_mut() {
            wb.set_input(0, row - 1, c, &text).unwrap();
        }
        format!("{text} in row {row}")
    } else if kind < 76 {
        // A different formula in the middle of a column.
        let c = 5 + rng.below(6) as u32;
        let row = r.max(1) + 1;
        let text = formula("=B{r}+100", row);
        for wb in books.iter_mut() {
            wb.set_input(0, row - 1, c, &text).unwrap();
        }
        format!("{text} in row {row} column {c}")
    } else if kind < 82 {
        let c = 4 + rng.below(8) as u32;
        for wb in books.iter_mut() {
            wb.clear(0, (r, c, r + rng_span(r), c), true, false);
        }
        format!("cleared from row {} in column {c}", r + 1)
    } else if kind < 88 {
        let count = 1 + rng.below(3) as u32;
        for wb in books.iter_mut() {
            wb.insert_rows(0, r, count).unwrap();
        }
        format!("{count} rows inserted at {}", r + 1)
    } else if kind < 94 {
        let count = 1 + rng.below(3) as u32;
        for wb in books.iter_mut() {
            wb.delete_rows(0, r, count).unwrap();
        }
        format!("{count} rows deleted at {}", r + 1)
    } else {
        for wb in books.iter_mut() {
            wb.undo();
        }
        "undo".to_string()
    }
}

fn rng_span(r: u32) -> u32 {
    r % 4
}

/// The formula columns F to K of the editing test.
const COLUMNS: [&str; 6] = [
    "=A{r}*B{r}",
    "=IF(F{r}>100,F{r}*0.9,F{r})",
    "=ROUND(G{r}/B{r},2)&\" \"&C{r}",
    "=I{p}+B{r}",
    "=SUMIFS($B$1:$B$400,$C$1:$C$400,C{r})",
    "=IFERROR(VLOOKUP(C{r},$C$1:$G$400,5,FALSE),0)+J{r}",
];

#[test]
fn edits_keep_bulk_and_single_cells_in_step() {
    for seed in 1..=6u64 {
        let mut rng = Rng(seed * 0x9E37_79B9);
        let rows = 120;
        let data = inputs(&mut rng, rows);
        let mut books = [workbook(&data, 0), workbook(&data, 2)];
        for wb in books.iter_mut() {
            wb.set_recording(true);
            wb.set_value(0, 0, 8, Value::Number(0.0));
            for row in 2..=rows {
                for (i, template) in COLUMNS.iter().enumerate() {
                    wb.set_input(0, row - 1, 5 + i as u32, &formula(template, row))
                        .unwrap();
                }
            }
            wb.recalc();
        }
        assert_same(&books[0], &books[1], "to begin with");
        assert!(books[1].grouped_formulas() > 500);
        for step in 0..160 {
            let what = edit(&mut rng, rows, &mut books);
            for wb in books.iter_mut() {
                wb.recalc();
            }
            assert_same(
                &books[0],
                &books[1],
                &format!("seed {seed}, step {step}: {what}"),
            );
        }
    }
}

#[test]
fn columns_that_feed_each_other_in_a_loop_are_left_to_single_cells() {
    // Each column reads the other one row up: no cell waits on itself, but
    // as whole columns they do.
    let build = |group_min: u32| {
        let mut wb = Workbook::new();
        wb.set_group_min(group_min);
        wb.set_input(0, 0, 0, "1").unwrap();
        wb.set_input(0, 0, 1, "2").unwrap();
        for row in 2..=40u32 {
            wb.set_input(0, row - 1, 0, &formula("=B{p}+1", row))
                .unwrap();
            wb.set_input(0, row - 1, 1, &formula("=A{r}*2", row))
                .unwrap();
        }
        wb.recalc();
        wb
    };
    let (singly, bulk) = (build(0), build(2));
    assert_same(&singly, &bulk, "columns in a loop");
    assert_eq!(singly.value(0, 3, 1), &Value::Number(30.0));

    // A column that really does read itself shows the same error either way.
    let circular = |group_min: u32| {
        let mut wb = Workbook::new();
        wb.set_group_min(group_min);
        for row in 1..=20u32 {
            wb.set_input(0, row - 1, 0, &formula("=B{r}+1", row))
                .unwrap();
            wb.set_input(0, row - 1, 1, &formula("=A{r}*2", row))
                .unwrap();
        }
        wb.recalc();
        wb
    };
    let (singly, bulk) = (circular(0), circular(2));
    assert_same(&singly, &bulk, "a real loop");
    assert_eq!(singly.value(0, 5, 0), &Value::Error(ErrorKind::Circ));
}

#[test]
fn a_group_waits_for_the_cells_it_reads_and_is_waited_for() {
    // A total over a group, read by a second group, read by a single cell.
    let build = |group_min: u32| {
        let mut wb = Workbook::new();
        wb.set_group_min(group_min);
        for row in 1..=30u32 {
            wb.set_input(0, row - 1, 0, &row.to_string()).unwrap();
            wb.set_input(0, row - 1, 1, &formula("=A{r}*2", row))
                .unwrap();
            wb.set_input(0, row - 1, 2, &formula("=B{r}/$E$1", row))
                .unwrap();
        }
        wb.set_input(0, 0, 4, "=SUM(B1:B30)").unwrap();
        wb.set_input(0, 1, 4, "=SUM(C1:C30)").unwrap();
        wb.set_input(0, 2, 4, "=C7&\" of the total\"").unwrap();
        wb.recalc();
        wb
    };
    let (mut singly, mut bulk) = (build(0), build(2));
    assert_same(&singly, &bulk, "to begin with");
    assert_eq!(bulk.value(0, 1, 4), &Value::Number(1.0));
    for wb in [&mut singly, &mut bulk] {
        wb.set_input(0, 6, 0, "700").unwrap();
        wb.recalc();
    }
    assert_same(&singly, &bulk, "after an edit");
    assert_eq!(bulk.grouped_formulas(), 60);
    assert_eq!(singly.grouped_formulas(), 0);
}

/// A sheet large enough for everything the bulk engine does with long
/// columns: several columns worked out in one go, a column that waits for
/// another, running totals beside them (one whose sums keep coming back to
/// zero, one that overflows), and whole-column formulas evaluated
/// alongside. Compared with single cells after each of a series of edits.
#[test]
fn a_large_sheet_of_columns_that_feed_each_other_agrees() {
    const ROWS: u32 = 22_000;
    let build = |group_min: u32| {
        let mut wb = Workbook::new();
        wb.set_recording(false);
        wb.set_group_min(group_min);
        for r in 0..ROWS {
            let n = r + 1;
            // A: numbers, with something else now and then.
            let a = match r % 3001 {
                17 => Value::text("seven"),
                900 => Value::Empty,
                _ => Value::Number((r % 97) as f64 + 1.0),
            };
            wb.set_value(0, r, 0, a);
            // B: sums that return to zero for the first third, then grow.
            let b = if r < 7000 {
                [0.1, 0.2, -0.3][(r % 3) as usize]
            } else {
                (r % 13) as f64 * 1.5
            };
            wb.set_value(0, r, 1, Value::Number(b));
            wb.set_value(
                0,
                r,
                2,
                Value::text(["north", "south", "east", "west"][(r % 4) as usize]),
            );
            // D: small, except for a stretch too large to add up.
            let d = if (15_000..15_040).contains(&r) {
                1e308
            } else {
                (r % 5) as f64
            };
            wb.set_value(0, r, 3, Value::Number(d));
            wb.set_input(0, r, 5, &format!("=A{n}*B{n}")).unwrap();
            wb.set_input(0, r, 6, &format!("=IF(F{n}>100,F{n}*0.9,F{n})"))
                .unwrap();
            wb.set_input(0, r, 7, &format!("=ROUND(G{n}/3,2)&\" \"&C{n}"))
                .unwrap();
            if r == 0 {
                wb.set_input(0, r, 8, "=B1").unwrap();
                wb.set_input(0, r, 9, "=D1").unwrap();
            } else {
                wb.set_input(0, r, 8, &format!("=I{r}+B{n}")).unwrap();
                wb.set_input(0, r, 9, &format!("=J{r}+D{n}")).unwrap();
            }
            wb.set_input(0, r, 10, &format!("=G{n}+I{n}")).unwrap();
        }
        for (r, text) in [
            format!("=SUM(G1:G{ROWS})"),
            format!("=SUMIF(C1:C{ROWS},\"north\",G1:G{ROWS})"),
            format!("=AVERAGE(F1:F{ROWS})"),
            format!("=SUM(I1:I{ROWS})"),
            format!("=COUNTIF(H1:H{ROWS},\"*north\")"),
            "=M1+M4".to_string(),
            format!("=SUM(K1:K{ROWS})"),
        ]
        .iter()
        .enumerate()
        {
            wb.set_input(0, r as u32, 12, text).unwrap();
        }
        wb.recalc();
        wb
    };
    let mut books = [build(0), build(2)];
    assert_same(&books[0], &books[1], "to begin with");
    assert!(books[1].grouped_formulas() > 100_000);
    // The running total in I comes back to exactly zero, as it does in a cell.
    assert_eq!(books[1].value(0, 2, 8), &Value::Number(0.0));
    let mut rng = Rng(0xFACADE);
    for step in 0..14 {
        let r = rng.below(ROWS as u64) as u32;
        let what = match step % 7 {
            0 => {
                for wb in books.iter_mut() {
                    wb.set_value(0, r, 0, Value::Number(1234.5));
                }
                format!("A{} changed", r + 1)
            }
            1 => {
                for wb in books.iter_mut() {
                    wb.set_value(0, r, 1, Value::Number(-7.25));
                    if step > 7 {
                        // Everything again, with the totals above the change
                        // as they were and those below it not.
                        wb.recalc_all();
                    }
                }
                format!("B{} changed", r + 1)
            }
            2 => {
                for wb in books.iter_mut() {
                    wb.set_value(0, r, 3, Value::Number(0.5));
                    wb.set_value(0, 15_010, 3, Value::Number(2.0));
                }
                format!("D{} changed", r + 1)
            }
            3 => {
                // A constant over a formula that other columns contain.
                for wb in books.iter_mut() {
                    wb.set_value(0, r, 6, Value::Number(3.25));
                }
                format!("a constant over G{}", r + 1)
            }
            4 => {
                for wb in books.iter_mut() {
                    wb.set_input(0, r, 5, &format!("=B{}+100", r + 1)).unwrap();
                }
                format!("another formula in F{}", r + 1)
            }
            5 => {
                for wb in books.iter_mut() {
                    wb.set_value(0, r, 2, Value::text("north"));
                    wb.set_value(0, r, 1, Value::text("not a number"));
                }
                format!("text in B{} and C{}", r + 1, r + 1)
            }
            _ => {
                for wb in books.iter_mut() {
                    wb.recalc_all();
                }
                "everything recalculated".to_string()
            }
        };
        for wb in books.iter_mut() {
            wb.recalc();
        }
        assert_same(&books[0], &books[1], &format!("step {step}: {what}"));
    }
}
