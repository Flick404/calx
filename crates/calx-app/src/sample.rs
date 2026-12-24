//! The workbook Calx opens with: three small sheets that show what it can do.

use calx_core::{Border, BorderKind, HAlign, Rgb, Workbook};

type Block = (u32, u32, u32, u32);

const HEADER_FILL: Rgb = Rgb(0xEE, 0xE9, 0xDD);
const ACCENT: Rgb = Rgb(0xB4, 0x4F, 0x26);
const SOFT: Rgb = Rgb(0xF6, 0xDD, 0xD3);
const MUTED: Rgb = Rgb(0x8A, 0x83, 0x75);

struct Builder<'a> {
    wb: &'a mut Workbook,
    sheet: usize,
}

impl Builder<'_> {
    fn put(&mut self, addr: &str, input: &str) {
        let (r, c) = calx_core::parse_cell(addr).expect("valid address");
        self.wb
            .set_input(self.sheet, r, c, input)
            .expect("valid sample input");
    }

    fn row(&mut self, addr: &str, inputs: &[&str]) {
        let (r, c) = calx_core::parse_cell(addr).expect("valid address");
        for (i, input) in inputs.iter().enumerate() {
            self.wb
                .set_input(self.sheet, r, c + i as u32, input)
                .expect("valid sample input");
        }
    }

    fn area(&self, range: &str) -> Block {
        calx_core::parse_area(range).expect("valid range")
    }

    fn format(&mut self, range: &str, code: &str) {
        let area = self.area(range);
        let code = code.to_string();
        self.wb
            .update_styles(self.sheet, area, &move |s| s.num_fmt = code.as_str().into());
    }

    fn bold(&mut self, range: &str) {
        let area = self.area(range);
        self.wb.update_styles(self.sheet, area, &|s| s.bold = true);
    }

    fn header(&mut self, range: &str) {
        let area = self.area(range);
        self.wb.update_styles(self.sheet, area, &|s| {
            s.bold = true;
            s.fill = Some(HEADER_FILL);
            s.borders.bottom = Border {
                kind: BorderKind::Thin,
                color: Some(MUTED),
            };
        });
    }

    fn title(&mut self, addr: &str, text: &str) {
        self.put(addr, text);
        let area = self.area(addr);
        self.wb.update_styles(self.sheet, area, &|s| {
            s.bold = true;
            s.font_size = Some(160);
            s.color = Some(ACCENT);
        });
    }

    fn note(&mut self, addr: &str, text: &str) {
        self.put(addr, text);
        let area = self.area(addr);
        self.wb.update_styles(self.sheet, area, &|s| {
            s.italic = true;
            s.color = Some(MUTED);
        });
    }

    fn align(&mut self, range: &str, h: HAlign) {
        let area = self.area(range);
        self.wb
            .update_styles(self.sheet, area, &move |s| s.h_align = h);
    }

    fn fill(&mut self, range: &str, color: Rgb) {
        let area = self.area(range);
        self.wb
            .update_styles(self.sheet, area, &move |s| s.fill = Some(color));
    }

    fn top_rule(&mut self, range: &str) {
        let area = self.area(range);
        self.wb.update_styles(self.sheet, area, &|s| {
            s.borders.top = Border {
                kind: BorderKind::Thin,
                color: Some(MUTED),
            };
            s.bold = true;
        });
    }

    fn width(&mut self, col: &str, px: f32) {
        let c = calx_core::col_index(col).expect("valid column");
        self.wb.sheet_mut(self.sheet).col_widths.insert(c, px);
    }
}

fn budget(wb: &mut Workbook) {
    let mut b = Builder { wb, sheet: 0 };
    b.title("A1", "Household budget");
    b.note(
        "A2",
        "Change any number: the totals, shares and the verdict follow.",
    );
    b.row(
        "A4",
        &[
            "Category", "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Total", "Share",
        ],
    );
    let rows: [(&str, [u32; 6]); 6] = [
        ("Rent", [1450, 1450, 1450, 1450, 1450, 1450]),
        ("Groceries", [412, 388, 455, 430, 402, 441]),
        ("Transport", [96, 121, 88, 140, 97, 110]),
        ("Utilities", [182, 176, 149, 121, 98, 94]),
        ("Leisure", [210, 145, 260, 190, 320, 275]),
        ("Savings", [400, 400, 400, 500, 500, 500]),
    ];
    for (i, (name, months)) in rows.iter().enumerate() {
        let r = 5 + i;
        b.put(&format!("A{r}"), name);
        for (m, v) in months.iter().enumerate() {
            let col = calx_core::col_name(1 + m as u32);
            b.put(&format!("{col}{r}"), &v.to_string());
        }
        b.put(&format!("H{r}"), &format!("=SUM(B{r}:G{r})"));
        b.put(&format!("I{r}"), &format!("=H{r}/$H$11"));
    }
    b.put("A11", "Total");
    for col in ["B", "C", "D", "E", "F", "G", "H"] {
        b.put(&format!("{col}11"), &format!("=SUM({col}5:{col}10)"));
    }
    b.put("I11", "=SUM(I5:I10)");
    b.put("A13", "Income");
    b.row("B13", &["2900", "2900", "2900", "3050", "3050", "3050"]);
    b.put("H13", "=SUM(B13:G13)");
    b.put("A14", "Left over");
    for col in ["B", "C", "D", "E", "F", "G", "H"] {
        b.put(&format!("{col}14"), &format!("={col}13-{col}11"));
    }
    b.put("A16", "Verdict");
    b.put("B16", "=IF(H14>=0,\"On track: \"&TEXT(H14,\"#,##0\")&\" to spare\",\"Over by \"&TEXT(-H14,\"#,##0\"))");
    b.put("A17", "Largest cost");
    b.put("B17", "=INDEX(A5:A10,MATCH(MAX(H5:H10),H5:H10,0))");
    b.put("A18", "Best month");
    b.put("B18", "=INDEX(B4:G4,MATCH(MAX(B14:G14),B14:G14,0))");

    b.header("A4:I4");
    b.align("B4:I4", HAlign::Right);
    b.format("B5:H14", "#,##0");
    b.format("I5:I11", "0.0%");
    b.top_rule("A11:I11");
    b.bold("A13:A18");
    b.fill("A14:H14", SOFT);
    b.width("A", 118.0);
    b.width("H", 92.0);
    b.wb.sheet_mut(0).frozen_rows = 4;
}

fn orders(wb: &mut Workbook) {
    let sheet = wb.add_sheet("Orders").expect("fresh sheet name");
    let mut b = Builder { wb, sheet };
    b.row(
        "A1",
        &["Date", "Region", "Product", "Units", "Price", "Revenue"],
    );
    let regions = ["North", "South", "East", "West"];
    let products = [
        ("Kettle", 34.0),
        ("Lamp", 58.5),
        ("Chair", 129.0),
        ("Desk", 310.0),
        ("Shelf", 76.0),
    ];
    for i in 0..24u32 {
        let r = i + 2;
        // A fixed, made-up pattern: the same every time the sample is built.
        let day = 1 + (i * 7) % 28;
        let month = 1 + (i / 4) % 6;
        let region = regions[((i * 3 + i / 5) % 4) as usize];
        let (product, price) = products[((i * 2 + i / 3) % 5) as usize];
        let units = 2 + (i * 5 + 3) % 17;
        b.row(
            &format!("A{r}"),
            &[
                &format!("2026-{month:02}-{day:02}"),
                region,
                product,
                &units.to_string(),
                &price.to_string(),
            ],
        );
        b.put(&format!("F{r}"), &format!("=D{r}*E{r}"));
    }
    b.header("A1:F1");
    b.align("D1:F1", HAlign::Right);
    b.format("E2:F25", "#,##0.00");

    b.put("H1", "By region");
    b.put("I1", "Revenue");
    b.put("H2", "=SORT(UNIQUE(B2:B25))");
    b.put("I2", "=SUMIFS(F2:F25,B2:B25,H2#)");
    b.put("H7", "Total");
    b.put("I7", "=SUM(F2:F25)");
    b.header("H1:I1");
    b.align("I1", HAlign::Right);
    b.format("I2:I7", "#,##0.00");
    b.top_rule("H7:I7");

    b.put("H9", "Five largest orders");
    b.put("H10", "=TAKE(SORT(CHOOSECOLS(A2:F25,1,3,6),3,-1),5)");
    b.bold("H9");
    b.format("H10:H14", "d mmm");
    b.format("J10:J14", "#,##0.00");

    b.put("H16", "Look up a product");
    b.put("H17", "Chair");
    b.put("I17", "=XLOOKUP(H17,C2:C25,E2:E25,\"not sold\")");
    b.put("J17", "=COUNTIF(C2:C25,H17)&\" orders\"");
    b.bold("H16");
    b.fill("H17", SOFT);
    b.format("I17", "#,##0.00");
    b.note(
        "H19",
        "The lists in H2, I2 and H10 are single formulas that spill.",
    );
    b.width("A", 96.0);
    b.width("H", 104.0);
    b.width("I", 96.0);
    b.width("J", 96.0);
    b.wb.sheet_mut(sheet).frozen_rows = 1;
}

fn loan(wb: &mut Workbook) {
    let sheet = wb.add_sheet("Loan").expect("fresh sheet name");
    let mut b = Builder { wb, sheet };
    b.title("A1", "Loan calculator");
    b.put("A3", "Amount");
    b.put("B3", "240000");
    b.put("A4", "Yearly rate");
    b.put("B4", "4.2%");
    b.put("A5", "Years");
    b.put("B5", "25");
    b.put("A7", "Monthly payment");
    b.put("B7", "=PMT(B4/12,B5*12,-B3)");
    b.put("A8", "Total paid");
    b.put("B8", "=B7*B5*12");
    b.put("A9", "Total interest");
    b.put("B9", "=B8-B3");
    b.put("A10", "Interest share");
    b.put("B10", "=B9/B8");
    b.fill("B3:B5", SOFT);
    b.bold("A7:A10");
    b.format("B3", "#,##0");
    b.format("B7:B9", "#,##0.00");
    b.format("B10", "0.0%");

    b.row("D3", &["Month", "Interest", "Principal", "Balance"]);
    b.put("D4", "=SEQUENCE(12)");
    b.put("E4", "=IPMT($B$4/12,D4#,$B$5*12,-$B$3)");
    b.put("F4", "=PPMT($B$4/12,D4#,$B$5*12,-$B$3)");
    b.put("G4", "=$B$3+CUMPRINC($B$4/12,$B$5*12,$B$3,1,D4#,0)");
    b.header("D3:G3");
    b.align("D3:G3", HAlign::Right);
    b.format("E4:G15", "#,##0.00");
    b.note(
        "D17",
        "The first year, from three formulas in E4, F4 and G4.",
    );
    b.width("A", 128.0);
    b.width("B", 104.0);
}

/// Builds the sample workbook.
pub fn workbook() -> Workbook {
    let mut wb = Workbook::new();
    wb.set_recording(false);
    wb.rename_sheet(0, "Budget").expect("valid sheet name");
    budget(&mut wb);
    orders(&mut wb);
    loan(&mut wb);
    wb.recalc_all();
    wb.set_recording(true);
    wb.clear_history();
    wb
}

#[cfg(test)]
mod tests {
    use calx_core::Value;

    #[test]
    fn the_sample_has_no_errors() {
        let wb = super::workbook();
        assert_eq!(wb.sheet_count(), 3);
        for (si, sheet) in wb.sheets().iter().enumerate() {
            for (r, c, cell) in sheet.cells() {
                assert!(
                    !cell.value.is_error(),
                    "{}!{} is {:?} ({:?})",
                    sheet.name(),
                    calx_core::cell_name(r, c),
                    cell.value,
                    wb.formula_text(si, r, c)
                );
            }
        }
        // A few spot checks.
        assert_eq!(wb.value(0, 10, 7), &Value::Number(16_800.0));
        assert!(matches!(wb.value(0, 15, 1), Value::Text(s) if s.starts_with("On track")));
        assert_eq!(wb.value(1, 1, 7), &Value::text("East"));
        assert_eq!(wb.value(1, 4, 7), &Value::text("West"));
        assert!(matches!(wb.value(2, 6, 1), Value::Number(n) if (*n - 1_293.47).abs() < 0.01));
        assert_eq!(wb.value(2, 14, 3), &Value::Number(12.0));
    }
}
