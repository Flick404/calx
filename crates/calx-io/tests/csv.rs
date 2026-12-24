use std::path::Path;

use calx_core::*;
use calx_io::{read_csv, write_csv, CsvOptions};

fn read(text: &str) -> Workbook {
    read_csv(text, &CsvOptions::default())
}

fn write(wb: &Workbook) -> String {
    write_csv(wb, 0, &CsvOptions::default())
}

fn grid(wb: &Workbook) -> Vec<Vec<String>> {
    let (rows, cols) = wb.sheet(0).used_size();
    (0..rows)
        .map(|r| (0..cols).map(|c| wb.display_text(0, r, c)).collect())
        .collect()
}

fn with_formulas() -> CsvOptions {
    CsvOptions {
        formulas: true,
        ..CsvOptions::default()
    }
}

#[test]
fn quotes_newlines_and_line_ends() {
    let expected = [["a,b", "say \"hi\"", "two\nlines"], ["1", "", "x"]];
    for eol in ["\n", "\r\n", "\r"] {
        for end in ["", eol] {
            let text = format!("\u{FEFF}\"a,b\",\"say \"\"hi\"\"\",\"two\nlines\"{eol}1,,x{end}");
            assert_eq!(grid(&read(&text)), expected, "{text:?}");
        }
    }
    // Sloppy input: text after a closing quote, a quote inside, one never closed.
    assert_eq!(
        grid(&read("\"a\"b,c\"d,\"e,f\n")),
        [["ab", "c\"d", "e,f\n"]]
    );
    assert_eq!(read("").sheet(0).used_size(), (0, 0));
    assert_eq!(read("").sheet(0).name(), "Sheet1");
    // A blank line is a row.
    assert_eq!(read("a\n\nb").value(0, 2, 0), &Value::text("b"));
}

#[test]
fn delimiters_are_detected() {
    for (text, cols) in [
        ("a,b,c\n1,2,3", 3),
        ("a;b;c\n1,5;2,5;3,5", 3),
        ("a\tb\n1,5\t2;5", 2),
        ("name,note\nx,\"a;b;c\"\ny,\"d;e;f\"", 2),
        ("only one column\nhere", 1),
        ("a, b\nfirst; then\n1, 2\n3, 4", 2),
    ] {
        assert_eq!(read(text).sheet(0).used_size().1, cols, "{text:?}");
    }
    let forced = CsvOptions {
        delimiter: Some(b'|'),
        formulas: false,
    };
    assert_eq!(
        read_csv("a|b,c;d", &forced).value(0, 0, 1),
        &Value::text("b,c;d")
    );
}

#[test]
fn fields_are_read_like_typed_input() {
    let wb = read("12.5,2024-02-29,true,1/2,50%, padded ,=1+1,żółw\n");
    let values: Vec<Value> = (0..8).map(|c| wb.value(0, 0, c).clone()).collect();
    assert_eq!(
        values,
        [
            Value::Number(12.5),
            Value::Number(45351.0),
            Value::Bool(true),
            Value::text("1/2"),
            Value::Number(0.5),
            Value::text(" padded "),
            Value::text("=1+1"),
            Value::text("żółw"),
        ]
    );
    assert_eq!(wb.display_text(0, 0, 1), "2024-02-29");
    assert!(!wb.can_undo());

    let wb = read_csv("2,=A1*3,=1+", &with_formulas());
    assert_eq!(wb.value(0, 0, 1), &Value::Number(6.0));
    assert_eq!(wb.value(0, 0, 2), &Value::text("=1+"));
}

#[test]
fn writing() {
    let mut wb = Workbook::new();
    wb.set_value(0, 0, 0, Value::Number(0.1 + 0.2));
    wb.set_style(0, 0, 0, Style::default().with_format("0"));
    wb.set_input(0, 0, 1, "2024-02-29").unwrap();
    wb.set_value(0, 0, 2, Value::text("a,\"b\"\nc"));
    wb.set_value(0, 0, 3, Value::Bool(false));
    wb.set_input(0, 1, 0, "=1/0").unwrap();
    wb.set_input(0, 1, 2, "={1;2}*2").unwrap();
    wb.recalc();
    assert_eq!(
        write(&wb),
        "0.3,2024-02-29,\"a,\"\"b\"\"\nc\",FALSE\r\n#DIV/0!,,2,\r\n,,4,\r\n"
    );
    let formulas = write_csv(&wb, 0, &with_formulas());
    assert!(
        formulas.ends_with("=1/0,,={1;2}*2,\r\n,,,\r\n"),
        "{formulas:?}"
    );
    let semicolons = CsvOptions {
        delimiter: Some(b';'),
        formulas: true,
    };
    assert!(write_csv(&wb, 0, &semicolons).contains(";\"={1;2}*2\";"));
    assert_eq!(write_csv(&wb, 9, &CsvOptions::default()), "");

    let back = read(&write(&wb));
    assert_eq!(back.value(0, 0, 2), wb.value(0, 0, 2));
    assert_eq!(write(&back), write(&wb));
}

#[test]
fn files_by_extension() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"));
    let wb = read("a;b,1");
    for name in ["t.csv", "t.tsv", "t.txt"] {
        let path = dir.join(name);
        calx_io::save(&wb, &path).unwrap();
        let back = calx_io::load(&path).unwrap();
        assert!(back.warnings.is_empty());
        assert_eq!(grid(&back.workbook), grid(&wb), "{name}");
    }
    let latin = dir.join("latin.csv");
    std::fs::write(&latin, b"caf\xE9,\x80 5").unwrap();
    let back = calx_io::load(&latin).unwrap();
    assert_eq!(back.workbook.value(0, 0, 0), &Value::text("café"));
    assert_eq!(back.warnings.len(), 1);
    assert!(matches!(
        calx_io::load(&dir.join("missing.xlsx")),
        Err(calx_io::Error::Io(_))
    ));
    assert!(matches!(
        calx_io::load(&dir.join("a.pdf")),
        Err(calx_io::Error::Format(_))
    ));
    assert!(matches!(
        calx_io::save(&wb, &dir.join("a.xlsm")),
        Err(calx_io::Error::Format(_))
    ));
}
