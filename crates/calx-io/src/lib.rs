//! # calx-io
//!
//! Reads and writes `.xlsx` and `.csv` files for [`calx_core::Workbook`].
//!
//! Everything works on bytes and strings, so the crate also builds for the
//! web. [`load`] and [`save`] add file paths on top where there is a file
//! system.
//!
//! ```
//! use calx_core::{Value, Workbook};
//!
//! let mut wb = Workbook::new();
//! wb.set_input(0, 0, 0, "21").unwrap();
//! wb.set_input(0, 1, 0, "=A1*2").unwrap();
//! wb.recalc();
//!
//! let bytes = calx_io::write_xlsx(&wb).unwrap();
//! let loaded = calx_io::read_xlsx(&bytes).unwrap();
//! assert_eq!(loaded.workbook.value(0, 1, 0), &Value::Number(42.0));
//! assert_eq!(loaded.cached[0].value, Value::Number(42.0));
//! ```

mod csv;
mod formula;
mod read;
mod styles;
mod write;
mod xml;

use std::fmt;

pub use csv::{read_csv, write_csv, CsvOptions};
pub use read::read_xlsx;
pub use write::write_xlsx;

/// A workbook read from a file.
pub struct Loaded {
    pub workbook: calx_core::Workbook,
    /// What could not be carried over, in words meant for the user.
    pub warnings: Vec<String>,
    /// The results the file stored for its formulas.
    pub cached: Vec<CachedValue>,
}

/// The value a file stored for a formula cell (what the program that wrote
/// the file had computed).
#[derive(Clone, Debug, PartialEq)]
pub struct CachedValue {
    pub sheet: usize,
    pub row: u32,
    pub col: u32,
    pub value: calx_core::Value,
}

/// Why a file could not be read or written.
#[derive(Debug)]
pub enum Error {
    /// The file is not a readable zip archive.
    Zip(String),
    /// A part of the file is not well-formed XML.
    Xml(String),
    /// The file is not a kind of workbook Calx understands.
    Format(String),
    /// The file system reported an error.
    Io(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Zip(m) => write!(f, "The file is damaged or not an .xlsx file: {m}"),
            Error::Xml(m) => write!(f, "The file contains invalid XML: {m}"),
            Error::Format(m) => f.write_str(m),
            Error::Io(m) => write!(f, "The file could not be accessed: {m}"),
        }
    }
}

impl std::error::Error for Error {}

#[cfg(not(target_arch = "wasm32"))]
fn extension(path: &std::path::Path) -> String {
    path.extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default()
}

/// Reads a file, choosing the format by its extension: `.xlsx` and `.xlsm`,
/// or `.csv`, `.tsv` and `.txt`.
#[cfg(not(target_arch = "wasm32"))]
pub fn load(path: &std::path::Path) -> Result<Loaded, Error> {
    let ext = extension(path);
    let read = || std::fs::read(path).map_err(|e| Error::Io(e.to_string()));
    match ext.as_str() {
        "xlsx" | "xlsm" => read_xlsx(&read()?),
        "csv" | "tsv" | "txt" => {
            let delimiter = if ext == "tsv" { Some(b'\t') } else { None };
            let (text, mut warnings) = csv::decode(&read()?);
            let (workbook, complete) = csv::parse(
                &text,
                &CsvOptions {
                    delimiter,
                    formulas: false,
                },
            );
            if !complete {
                warnings.push("The file has more rows or columns than a sheet can hold; the rest was left out.".into());
            }
            Ok(Loaded {
                workbook,
                warnings,
                cached: Vec::new(),
            })
        }
        _ => Err(Error::Format(format!(
            "Calx cannot open files of type \".{ext}\"."
        ))),
    }
}

/// Writes a file, choosing the format by its extension: `.xlsx`, or `.csv`,
/// `.tsv` and `.txt` (the last two tab-separated), which hold the first
/// sheet's values only.
#[cfg(not(target_arch = "wasm32"))]
pub fn save(wb: &calx_core::Workbook, path: &std::path::Path) -> Result<(), Error> {
    let ext = extension(path);
    let bytes = match ext.as_str() {
        "xlsx" => write_xlsx(wb)?,
        // Excel refuses an .xlsm file without the macro content type.
        "xlsm" => {
            return Err(Error::Format(
                "Calx cannot save macro workbooks; save the file as .xlsx instead.".into(),
            ))
        }
        "csv" | "tsv" | "txt" => {
            let delimiter = Some(if ext == "csv" { b',' } else { b'\t' });
            write_csv(
                wb,
                0,
                &CsvOptions {
                    delimiter,
                    formulas: false,
                },
            )
            .into_bytes()
        }
        _ => {
            return Err(Error::Format(format!(
                "Calx cannot save files of type \".{ext}\"."
            )))
        }
    };
    std::fs::write(path, bytes).map_err(|e| Error::Io(e.to_string()))
}
