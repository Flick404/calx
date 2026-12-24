//! The differences between formulas as Calx shows them and as .xlsx files
//! store them, beyond the prefixes `Workbook::print_expr` already writes.

use std::sync::Arc;

use calx_core::{Expr, Workbook};

/// Functions newer than the file format that Calx may not know itself.
/// Without the prefix a spreadsheet would not recognise them either.
const NEWER: &[&str] = &[
    "ANCHORARRAY",
    "BYCOL",
    "BYROW",
    "CHOOSECOLS",
    "CHOOSEROWS",
    "CONCAT",
    "DROP",
    "EXPAND",
    "FILTER",
    "HSTACK",
    "IFNA",
    "IFS",
    "ISOMITTED",
    "LAMBDA",
    "LET",
    "MAKEARRAY",
    "MAP",
    "MAXIFS",
    "MINIFS",
    "RANDARRAY",
    "REDUCE",
    "REGEXEXTRACT",
    "REGEXREPLACE",
    "REGEXTEST",
    "SCAN",
    "SEQUENCE",
    "SINGLE",
    "SORT",
    "SORTBY",
    "SWITCH",
    "TAKE",
    "TEXTAFTER",
    "TEXTBEFORE",
    "TEXTJOIN",
    "TEXTSPLIT",
    "TOCOL",
    "TOROW",
    "TRIMRANGE",
    "UNIQUE",
    "VSTACK",
    "WRAPCOLS",
    "WRAPROWS",
    "XLOOKUP",
    "XMATCH",
];

/// Turns what the parser made of file-only notation into Calx's own.
pub fn import(e: Expr) -> Expr {
    match e {
        Expr::UnknownFunc(name, mut args) => {
            if &*name == "ANCHORARRAY" && args.len() == 1 {
                if let Some(x) = args.pop() {
                    return Expr::Spill(Box::new(import(x)));
                }
            }
            Expr::UnknownFunc(name, args.into_iter().map(import).collect())
        }
        Expr::Func(spec, args) => Expr::Func(spec, args.into_iter().map(import).collect()),
        Expr::Unary(op, x) => Expr::Unary(op, Box::new(import(*x))),
        Expr::Binary(op, a, b) => Expr::Binary(op, Box::new(import(*a)), Box::new(import(*b))),
        Expr::Paren(x) => Expr::Paren(Box::new(import(*x))),
        Expr::Spill(x) => Expr::Spill(Box::new(import(*x))),
        other => other,
    }
}

/// Formula text for a file, without the leading `=`.
pub fn export(wb: &Workbook, e: &Expr) -> String {
    let mut special = false;
    e.walk(&mut |x| special |= matches!(x, Expr::UnknownFunc(..) | Expr::Spill(_)));
    if special {
        wb.print_expr(&rewrite(e, &mut Vec::new()), true)
    } else {
        wb.print_expr(e, true)
    }
}

/// `params` holds the LAMBDA parameters in scope.
fn rewrite(e: &Expr, params: &mut Vec<Arc<str>>) -> Expr {
    let boxed = |x: &Expr, params: &mut Vec<Arc<str>>| Box::new(rewrite(x, params));
    match e {
        // `A1#` only exists on screen.
        Expr::Spill(x) => {
            Expr::UnknownFunc(Arc::from("_xlfn.ANCHORARRAY"), vec![rewrite(x, params)])
        }
        Expr::UnknownFunc(name, args) => {
            let depth = params.len();
            if &**name == "LAMBDA" {
                for a in args.iter().take(args.len().saturating_sub(1)) {
                    if let Expr::Name(n) = a {
                        params.push(n.clone());
                    }
                }
            }
            let args = args.iter().map(|a| rewrite(a, params)).collect();
            params.truncate(depth);
            let name = if &**name == "FILTER" || &**name == "SORT" {
                Arc::from(format!("_xlfn._xlws.{name}"))
            } else if NEWER.contains(&&**name) {
                Arc::from(format!("_xlfn.{name}"))
            } else {
                name.clone()
            };
            Expr::UnknownFunc(name, args)
        }
        Expr::Name(n) if params.iter().any(|p| p.eq_ignore_ascii_case(n)) => {
            Expr::Name(Arc::from(format!("_xlpm.{n}")))
        }
        Expr::Func(spec, args) => {
            Expr::Func(spec, args.iter().map(|a| rewrite(a, params)).collect())
        }
        Expr::Unary(op, x) => Expr::Unary(*op, boxed(x, params)),
        Expr::Binary(op, a, b) => Expr::Binary(*op, boxed(a, params), boxed(b, params)),
        Expr::Paren(x) => Expr::Paren(boxed(x, params)),
        other => other.clone(),
    }
}

/// True when a formula such as `SUM(A1:A3*2)` calculates with whole ranges.
/// A file has to mark it as an array formula even if its result is a single
/// value; otherwise other spreadsheets take just one cell of each range.
pub fn needs_array(wb: &Workbook, e: &Expr) -> bool {
    let mut needed = false;
    scan(wb, e, &mut needed, 0);
    needed
}

/// Returns whether `e` stands for more than one value; sets `needed` when
/// something that expects single values is handed several.
fn scan(wb: &Workbook, e: &Expr, needed: &mut bool, depth: u32) -> bool {
    match e {
        Expr::Range { a, b, .. } => (a.row, a.col) != (b.row, b.col),
        Expr::Array(a) => a.len() > 1,
        Expr::Spill(_) => true,
        Expr::Name(n) if depth < 8 => {
            let mut inner = false;
            wb.defined_name(n)
                .is_some_and(|x| scan(wb, x, &mut inner, depth + 1))
        }
        Expr::Paren(x) => scan(wb, x, needed, depth),
        Expr::Unary(_, x) => {
            let many = scan(wb, x, needed, depth);
            *needed |= many;
            many
        }
        Expr::Binary(op, a, b) => {
            let many = scan(wb, a, needed, depth) | scan(wb, b, needed, depth);
            if *op == calx_core::ast::BinOp::Range {
                return true;
            }
            *needed |= many;
            many
        }
        Expr::Func(spec, args) => {
            let mut inner = false;
            let mut lifted = false;
            let mut has_if = false;
            for (i, a) in args.iter().enumerate() {
                lifted |= scan(wb, a, &mut inner, depth) && !spec.accepts_array(i);
                a.walk(&mut |x| has_if |= matches!(x, Expr::Func(f, _) if f.name == "IF"));
            }
            // SUMPRODUCT calculates with whole ranges everywhere, except inside IF.
            if spec.name != "SUMPRODUCT" || has_if {
                *needed |= inner | lifted;
            }
            lifted
        }
        Expr::UnknownFunc(_, args) => {
            for a in args {
                scan(wb, a, needed, depth);
            }
            false
        }
        _ => false,
    }
}
