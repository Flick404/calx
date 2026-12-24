//! Formula lexer and parser.
//!
//! The grammar is the one spreadsheet users already know: `A1` references,
//! `$` markers, `Sheet!A1`, ranges, the usual operators, function calls and
//! array constants. Operator precedence, from tightest to loosest:
//! `:`  unary `-`  `%`  `^`  `* /`  `+ -`  `&`  comparisons.
//! Every binary operator is left-associative, so `2^3^2` is 64 and `-2^2` is 4.

use std::fmt;
use std::sync::Arc;

use crate::addr::{col_index, SheetId, MAX_COLS, MAX_ROWS};
use crate::ast::{BinOp, CellRef, Expr, RangeKind, SheetRef, UnOp};
use crate::functions;
use crate::value::{Array, ErrorKind, Value};

/// A formula that could not be parsed.
#[derive(Clone, Debug, PartialEq)]
pub struct ParseError {
    pub message: String,
    /// Byte offset into the formula text where the problem was found.
    pub pos: usize,
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ParseError {}

/// What the parser needs to know about the workbook.
pub trait ParseContext {
    fn sheet_id(&self, name: &str) -> Option<SheetId>;
}

/// A context with no sheets: every `Sheet!A1` reference stays unresolved.
pub struct NoSheets;

impl ParseContext for NoSheets {
    fn sheet_id(&self, _name: &str) -> Option<SheetId> {
        None
    }
}

#[derive(Clone, Debug, PartialEq)]
enum Tok {
    Num(f64),
    Str(String),
    Err(ErrorKind),
    Ident(String),
    Cell(CellRef),
    Range(CellRef, CellRef, RangeKind),
    Sheet(String),
    Plus,
    Minus,
    Star,
    Slash,
    Caret,
    Amp,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    Percent,
    Colon,
    Comma,
    Semi,
    LParen,
    RParen,
    LBrace,
    RBrace,
    Hash,
    At,
    End,
}

struct Lexer<'a> {
    src: &'a str,
    bytes: &'a [u8],
    pos: usize,
}

fn is_ident_start(c: char) -> bool {
    c.is_alphabetic() || c == '_' || c == '\\'
}

fn is_ident_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '.' || c == '\\'
}

impl<'a> Lexer<'a> {
    fn new(src: &'a str) -> Lexer<'a> {
        Lexer {
            src,
            bytes: src.as_bytes(),
            pos: 0,
        }
    }

    fn peek_char(&self) -> Option<char> {
        self.src[self.pos..].chars().next()
    }

    fn char_at(&self, i: usize) -> Option<char> {
        self.src.get(i..).and_then(|s| s.chars().next())
    }

    fn err<T>(&self, message: impl Into<String>, pos: usize) -> Result<T, ParseError> {
        Err(ParseError {
            message: message.into(),
            pos,
        })
    }

    /// `$`-optional column letters starting at `i`.
    fn scan_col(&self, i: usize) -> Option<(bool, u32, usize)> {
        let mut j = i;
        let abs = self.bytes.get(j) == Some(&b'$');
        if abs {
            j += 1;
        }
        let start = j;
        while j < self.bytes.len() && self.bytes[j].is_ascii_alphabetic() && j - start < 4 {
            j += 1;
        }
        if j == start || j - start > 3 {
            return None;
        }
        let col = col_index(&self.src[start..j])?;
        Some((abs, col, j))
    }

    /// `$`-optional row digits starting at `i`.
    fn scan_row(&self, i: usize) -> Option<(bool, u32, usize)> {
        let mut j = i;
        let abs = self.bytes.get(j) == Some(&b'$');
        if abs {
            j += 1;
        }
        let start = j;
        while j < self.bytes.len() && self.bytes[j].is_ascii_digit() && j - start < 8 {
            j += 1;
        }
        if j == start || j - start > 7 {
            return None;
        }
        let row: u32 = self.src[start..j].parse().ok()?;
        if row == 0 || row > MAX_ROWS {
            return None;
        }
        Some((abs, row - 1, j))
    }

    fn scan_cell(&self, i: usize) -> Option<(CellRef, usize)> {
        let (abs_col, col, j) = self.scan_col(i)?;
        let (abs_row, row, k) = self.scan_row(j)?;
        Some((
            CellRef {
                row,
                col,
                abs_row,
                abs_col,
            },
            k,
        ))
    }

    /// True when a reference may end at `i`: the next character must not
    /// continue an identifier or open a function call.
    fn ref_boundary(&self, i: usize) -> bool {
        match self.char_at(i) {
            None => true,
            Some(c) => !(is_ident_char(c) || c == '(' || c == '!'),
        }
    }

    /// Tries to read a cell, a cell range, a column range or a row range.
    fn try_ref(&self) -> Option<(Tok, usize)> {
        let i = self.pos;
        if let Some((a, j)) = self.scan_cell(i) {
            if self.ref_boundary(j) {
                if self.bytes.get(j) == Some(&b':') {
                    if let Some((b, k)) = self.scan_cell(j + 1) {
                        if self.ref_boundary(k) {
                            return Some((Tok::Range(a, b, RangeKind::Cells), k));
                        }
                    }
                }
                return Some((Tok::Cell(a), j));
            }
        }
        if let Some((abs1, c1, j)) = self.scan_col(i) {
            if self.bytes.get(j) == Some(&b':') {
                if let Some((abs2, c2, k)) = self.scan_col(j + 1) {
                    let next_is_digit = self
                        .bytes
                        .get(k)
                        .is_some_and(|b| b.is_ascii_digit() || *b == b'$');
                    if self.ref_boundary(k) && !next_is_digit {
                        let a = CellRef {
                            row: 0,
                            col: c1,
                            abs_row: true,
                            abs_col: abs1,
                        };
                        let b = CellRef {
                            row: MAX_ROWS - 1,
                            col: c2,
                            abs_row: true,
                            abs_col: abs2,
                        };
                        return Some((Tok::Range(a, b, RangeKind::Cols), k));
                    }
                }
            }
        }
        if let Some((abs1, r1, j)) = self.scan_row(i) {
            if self.bytes.get(j) == Some(&b':') {
                if let Some((abs2, r2, k)) = self.scan_row(j + 1) {
                    if self.ref_boundary(k) && self.bytes.get(k) != Some(&b'.') {
                        let a = CellRef {
                            row: r1,
                            col: 0,
                            abs_row: abs1,
                            abs_col: true,
                        };
                        let b = CellRef {
                            row: r2,
                            col: MAX_COLS - 1,
                            abs_row: abs2,
                            abs_col: true,
                        };
                        return Some((Tok::Range(a, b, RangeKind::Rows), k));
                    }
                }
            }
        }
        None
    }

    fn number(&mut self) -> Result<Tok, ParseError> {
        let start = self.pos;
        let b = self.bytes;
        let mut i = self.pos;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        if i < b.len() && b[i] == b'.' {
            i += 1;
            while i < b.len() && b[i].is_ascii_digit() {
                i += 1;
            }
        }
        if i < b.len() && (b[i] == b'e' || b[i] == b'E') {
            let mut j = i + 1;
            if j < b.len() && (b[j] == b'+' || b[j] == b'-') {
                j += 1;
            }
            if j < b.len() && b[j].is_ascii_digit() {
                while j < b.len() && b[j].is_ascii_digit() {
                    j += 1;
                }
                i = j;
            }
        }
        self.pos = i;
        match self.src[start..i].parse::<f64>() {
            Ok(n) if n.is_finite() => Ok(Tok::Num(n)),
            _ => self.err("That number is not valid.", start),
        }
    }

    fn next(&mut self) -> Result<(Tok, usize), ParseError> {
        while let Some(c) = self.peek_char() {
            if c.is_whitespace() || c == '\u{a0}' {
                self.pos += c.len_utf8();
            } else {
                break;
            }
        }
        let start = self.pos;
        let Some(c) = self.peek_char() else {
            return Ok((Tok::End, start));
        };
        let simple = |tok: Tok, len: usize, lx: &mut Lexer| {
            lx.pos += len;
            Ok((tok, start))
        };
        match c {
            '+' => simple(Tok::Plus, 1, self),
            '-' => simple(Tok::Minus, 1, self),
            '*' => simple(Tok::Star, 1, self),
            '/' => simple(Tok::Slash, 1, self),
            '^' => simple(Tok::Caret, 1, self),
            '&' => simple(Tok::Amp, 1, self),
            '%' => simple(Tok::Percent, 1, self),
            ':' => simple(Tok::Colon, 1, self),
            ',' => simple(Tok::Comma, 1, self),
            ';' => simple(Tok::Semi, 1, self),
            '(' => simple(Tok::LParen, 1, self),
            ')' => simple(Tok::RParen, 1, self),
            '{' => simple(Tok::LBrace, 1, self),
            '}' => simple(Tok::RBrace, 1, self),
            '@' => simple(Tok::At, 1, self),
            '=' => simple(Tok::Eq, 1, self),
            '<' => match self.bytes.get(start + 1) {
                Some(b'=') => simple(Tok::Le, 2, self),
                Some(b'>') => simple(Tok::Ne, 2, self),
                _ => simple(Tok::Lt, 1, self),
            },
            '>' => match self.bytes.get(start + 1) {
                Some(b'=') => simple(Tok::Ge, 2, self),
                _ => simple(Tok::Gt, 1, self),
            },
            '"' => {
                let mut s = String::new();
                let mut i = start + 1;
                loop {
                    match self.char_at(i) {
                        None => {
                            return self.err("A text value is missing its closing quote.", start)
                        }
                        Some('"') => {
                            if self.bytes.get(i + 1) == Some(&b'"') {
                                s.push('"');
                                i += 2;
                            } else {
                                i += 1;
                                break;
                            }
                        }
                        Some(ch) => {
                            s.push(ch);
                            i += ch.len_utf8();
                        }
                    }
                }
                self.pos = i;
                Ok((Tok::Str(s), start))
            }
            '\'' => {
                let mut s = String::new();
                let mut i = start + 1;
                loop {
                    match self.char_at(i) {
                        None => {
                            return self.err("A sheet name is missing its closing quote.", start)
                        }
                        Some('\'') => {
                            if self.bytes.get(i + 1) == Some(&b'\'') {
                                s.push('\'');
                                i += 2;
                            } else {
                                i += 1;
                                break;
                            }
                        }
                        Some(ch) => {
                            s.push(ch);
                            i += ch.len_utf8();
                        }
                    }
                }
                if self.bytes.get(i) != Some(&b'!') {
                    return self.err("A quoted sheet name must be followed by `!`.", start);
                }
                self.pos = i + 1;
                Ok((Tok::Sheet(s), start))
            }
            '#' => {
                let rest = &self.src[start..];
                for e in ErrorKind::ALL {
                    let lit = e.as_str();
                    if rest.len() >= lit.len() && rest[..lit.len()].eq_ignore_ascii_case(lit) {
                        self.pos += lit.len();
                        return Ok((Tok::Err(e), start));
                    }
                }
                simple(Tok::Hash, 1, self)
            }
            '.' | '0'..='9' => {
                if c != '.' {
                    if let Some((tok, end)) = self.try_ref() {
                        self.pos = end;
                        return Ok((tok, start));
                    }
                } else if !self.bytes.get(start + 1).is_some_and(u8::is_ascii_digit) {
                    return self.err("Unexpected `.`.", start);
                }
                self.number().map(|t| (t, start))
            }
            '$' => match self.try_ref() {
                Some((tok, end)) => {
                    self.pos = end;
                    Ok((tok, start))
                }
                None => self.err("`$` must be part of a cell reference.", start),
            },
            c if is_ident_start(c) => {
                if let Some((tok, end)) = self.try_ref() {
                    self.pos = end;
                    return Ok((tok, start));
                }
                let mut i = start;
                while let Some(ch) = self.char_at(i) {
                    if is_ident_char(ch) {
                        i += ch.len_utf8();
                    } else {
                        break;
                    }
                }
                let word = self.src[start..i].to_string();
                if self.bytes.get(i) == Some(&b'!') {
                    self.pos = i + 1;
                    return Ok((Tok::Sheet(word), start));
                }
                self.pos = i;
                Ok((Tok::Ident(word), start))
            }
            other => self.err(format!("Unexpected character `{other}`."), start),
        }
    }
}

struct Parser<'a> {
    toks: Vec<(Tok, usize)>,
    i: usize,
    ctx: &'a dyn ParseContext,
    depth: usize,
}

const MAX_DEPTH: usize = 96;

impl<'a> Parser<'a> {
    fn peek(&self) -> &Tok {
        &self.toks[self.i].0
    }

    fn pos(&self) -> usize {
        self.toks[self.i].1
    }

    fn advance(&mut self) -> Tok {
        let t = self.toks[self.i].0.clone();
        if self.i + 1 < self.toks.len() {
            self.i += 1;
        }
        t
    }

    fn err<T>(&self, message: impl Into<String>) -> Result<T, ParseError> {
        Err(ParseError {
            message: message.into(),
            pos: self.pos(),
        })
    }

    fn sheet(&self, name: &str) -> SheetRef {
        match self.ctx.sheet_id(name) {
            Some(id) => SheetRef::Id(id),
            None => SheetRef::Missing(Arc::from(name)),
        }
    }

    fn expr(&mut self, min_bp: u8) -> Result<Expr, ParseError> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return self.err("The formula is nested too deeply.");
        }
        let mut lhs = self.prefix()?;
        loop {
            if *self.peek() == Tok::Percent {
                if 13 < min_bp {
                    break;
                }
                self.advance();
                lhs = Expr::Unary(UnOp::Percent, Box::new(lhs));
                continue;
            }
            let (lbp, rbp, op) = match self.peek() {
                Tok::Colon => (15, 16, BinOp::Range),
                Tok::Caret => (9, 10, BinOp::Pow),
                Tok::Star => (7, 8, BinOp::Mul),
                Tok::Slash => (7, 8, BinOp::Div),
                Tok::Plus => (5, 6, BinOp::Add),
                Tok::Minus => (5, 6, BinOp::Sub),
                Tok::Amp => (3, 4, BinOp::Concat),
                Tok::Eq => (1, 2, BinOp::Eq),
                Tok::Ne => (1, 2, BinOp::Ne),
                Tok::Lt => (1, 2, BinOp::Lt),
                Tok::Le => (1, 2, BinOp::Le),
                Tok::Gt => (1, 2, BinOp::Gt),
                Tok::Ge => (1, 2, BinOp::Ge),
                _ => break,
            };
            if lbp < min_bp {
                break;
            }
            self.advance();
            let rhs = self.expr(rbp)?;
            lhs = Expr::Binary(op, Box::new(lhs), Box::new(rhs));
        }
        self.depth -= 1;
        Ok(lhs)
    }

    fn prefix(&mut self) -> Result<Expr, ParseError> {
        match self.peek() {
            Tok::Minus => {
                self.advance();
                Ok(Expr::Unary(UnOp::Neg, Box::new(self.expr(11)?)))
            }
            Tok::Plus => {
                self.advance();
                Ok(Expr::Unary(UnOp::Plus, Box::new(self.expr(11)?)))
            }
            Tok::At => {
                self.advance();
                self.prefix()
            }
            _ => self.primary(),
        }
    }

    fn primary(&mut self) -> Result<Expr, ParseError> {
        let start = self.pos();
        let e = match self.advance() {
            Tok::Num(n) => Expr::Number(n),
            Tok::Str(s) => Expr::Text(Arc::from(s)),
            Tok::Err(e) => Expr::Error(e),
            Tok::LParen => {
                let inner = self.expr(0)?;
                if *self.peek() != Tok::RParen {
                    return self.err("A closing parenthesis `)` is missing.");
                }
                self.advance();
                Expr::Paren(Box::new(inner))
            }
            Tok::LBrace => self.array_constant()?,
            Tok::Sheet(name) => {
                let sheet = Some(self.sheet(&name));
                match self.advance() {
                    Tok::Cell(at) => Expr::Cell { sheet, at },
                    Tok::Range(a, b, kind) => Expr::Range { sheet, a, b, kind },
                    // A sheet-qualified defined name.
                    Tok::Ident(n) => Expr::Name(Arc::from(n)),
                    Tok::Err(e) => Expr::Error(e),
                    _ => {
                        return Err(ParseError {
                            message: format!("`{name}!` must be followed by a cell reference."),
                            pos: start,
                        })
                    }
                }
            }
            Tok::Cell(at) => Expr::Cell { sheet: None, at },
            Tok::Range(a, b, kind) => Expr::Range {
                sheet: None,
                a,
                b,
                kind,
            },
            Tok::Ident(name) => {
                if *self.peek() == Tok::LParen {
                    self.advance();
                    self.call(&name, start)?
                } else if name.eq_ignore_ascii_case("true") {
                    Expr::Bool(true)
                } else if name.eq_ignore_ascii_case("false") {
                    Expr::Bool(false)
                } else {
                    let plain = strip_prefixes(&name);
                    Expr::Name(Arc::from(plain))
                }
            }
            Tok::End => {
                return Err(ParseError {
                    message: "The formula is incomplete.".into(),
                    pos: start,
                })
            }
            Tok::RParen => {
                return Err(ParseError {
                    message: "Unexpected `)`.".into(),
                    pos: start,
                })
            }
            Tok::Comma => {
                return Err(ParseError {
                    message: "Unexpected `,`.".into(),
                    pos: start,
                })
            }
            other => {
                return Err(ParseError {
                    message: format!("Unexpected {}.", describe(&other)),
                    pos: start,
                })
            }
        };
        if matches!(e, Expr::Cell { .. } | Expr::Range { .. }) && *self.peek() == Tok::Hash {
            self.advance();
            return Ok(Expr::Spill(Box::new(e)));
        }
        Ok(e)
    }

    fn call(&mut self, name: &str, start: usize) -> Result<Expr, ParseError> {
        let mut args: Vec<Expr> = Vec::new();
        if *self.peek() == Tok::RParen {
            self.advance();
        } else {
            loop {
                if matches!(self.peek(), Tok::Comma | Tok::RParen) {
                    args.push(Expr::Missing);
                } else {
                    args.push(self.expr(0)?);
                }
                match self.peek() {
                    Tok::Comma => {
                        self.advance();
                        if *self.peek() == Tok::RParen {
                            args.push(Expr::Missing);
                            self.advance();
                            break;
                        }
                    }
                    Tok::RParen => {
                        self.advance();
                        break;
                    }
                    Tok::End => {
                        return self.err(format!("`{}(` is missing its closing parenthesis.", name))
                    }
                    _ => return self.err("Expected `,` or `)`."),
                }
            }
        }
        let upper = strip_prefixes(name).to_uppercase();
        match functions::lookup(&upper) {
            None => Ok(Expr::UnknownFunc(Arc::from(upper), args)),
            Some(spec) => {
                let n = args.len();
                if n < spec.min_args as usize
                    || (spec.max_args != u8::MAX && n > spec.max_args as usize)
                {
                    let want = if spec.max_args == u8::MAX {
                        format!("at least {}", spec.min_args)
                    } else if spec.min_args == spec.max_args {
                        format!("{}", spec.min_args)
                    } else {
                        format!("{} to {}", spec.min_args, spec.max_args)
                    };
                    return Err(ParseError {
                        message: format!(
                            "{} takes {want} argument{}, but {n} {} given. Usage: {}",
                            spec.name,
                            if want == "1" { "" } else { "s" },
                            if n == 1 { "was" } else { "were" },
                            spec.signature
                        ),
                        pos: start,
                    });
                }
                Ok(Expr::Func(spec, args))
            }
        }
    }

    fn array_constant(&mut self) -> Result<Expr, ParseError> {
        let mut rows: Vec<Vec<Value>> = vec![Vec::new()];
        loop {
            let negative = match self.peek() {
                Tok::Minus => {
                    self.advance();
                    true
                }
                Tok::Plus => {
                    self.advance();
                    false
                }
                _ => false,
            };
            let v = match self.advance() {
                Tok::Num(n) => Value::Number(if negative { -n } else { n }),
                Tok::Str(s) if !negative => Value::text(s),
                Tok::Err(e) if !negative => Value::Error(e),
                Tok::Ident(w) if !negative && w.eq_ignore_ascii_case("true") => Value::Bool(true),
                Tok::Ident(w) if !negative && w.eq_ignore_ascii_case("false") => Value::Bool(false),
                _ => {
                    return self.err(
                        "An array constant can only hold numbers, text, TRUE/FALSE and errors.",
                    )
                }
            };
            rows.last_mut().unwrap().push(v);
            match self.advance() {
                Tok::Comma => {}
                Tok::Semi => rows.push(Vec::new()),
                Tok::RBrace => break,
                _ => return self.err("Expected `,`, `;` or `}` in the array constant."),
            }
        }
        let width = rows[0].len();
        if rows.iter().any(|r| r.len() != width) {
            return self.err("Every row of an array constant must have the same number of items.");
        }
        Ok(Expr::Array(Arc::new(Array::from_rows(rows))))
    }
}

fn describe(t: &Tok) -> String {
    match t {
        Tok::Num(_) => "number".into(),
        Tok::Str(_) => "text".into(),
        Tok::Semi => "`;`".into(),
        Tok::RBrace => "`}`".into(),
        Tok::Colon => "`:`".into(),
        Tok::Hash => "`#`".into(),
        Tok::Percent => "`%`".into(),
        _ => "symbol".into(),
    }
}

/// Removes the prefixes .xlsx files put in front of newer function and parameter names.
fn strip_prefixes(name: &str) -> &str {
    let mut s = name;
    loop {
        let lower = s.get(..6).map(|p| p.to_ascii_lowercase());
        match lower.as_deref() {
            Some("_xlfn.") | Some("_xlws.") | Some("_xlpm.") => s = &s[6..],
            _ => break,
        }
    }
    s
}

/// Parses formula text (with or without the leading `=`).
pub fn parse_formula(src: &str, ctx: &dyn ParseContext) -> Result<Expr, ParseError> {
    let trimmed = src.trim_start();
    let offset = src.len() - trimmed.len();
    let (body, offset) = match trimmed.strip_prefix('=') {
        Some(rest) => (rest, offset + 1),
        None => (trimmed, offset),
    };
    let mut lexer = Lexer::new(body);
    let mut toks = Vec::new();
    loop {
        let (tok, pos) = lexer.next().map_err(|mut e| {
            e.pos += offset;
            e
        })?;
        let end = tok == Tok::End;
        toks.push((tok, pos + offset));
        if end {
            break;
        }
    }
    let mut parser = Parser {
        toks,
        i: 0,
        ctx,
        depth: 0,
    };
    if *parser.peek() == Tok::End {
        return parser.err("The formula is empty.");
    }
    let expr = parser.expr(0)?;
    match parser.peek() {
        Tok::End => Ok(expr),
        Tok::RParen => parser.err("There is a `)` without a matching `(`."),
        Tok::Comma => parser.err("Unexpected `,` outside a function call."),
        _ => parser.err("The formula has something unexpected after a complete expression."),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ast::Printer;

    struct Sheets;
    impl ParseContext for Sheets {
        fn sheet_id(&self, name: &str) -> Option<SheetId> {
            match name.to_ascii_lowercase().as_str() {
                "sheet1" => Some(0),
                "data" => Some(1),
                "my sheet" => Some(2),
                _ => None,
            }
        }
    }

    fn name_of(id: SheetId) -> Option<String> {
        ["Sheet1", "Data", "My Sheet"]
            .get(id as usize)
            .map(|s| s.to_string())
    }

    fn round(src: &str) -> String {
        let e = parse_formula(src, &Sheets).unwrap_or_else(|e| panic!("{src}: {e}"));
        Printer {
            sheet_name: &name_of,
            xlsx: false,
        }
        .print(&e)
    }

    #[test]
    fn prints_back_what_it_parsed() {
        for src in [
            "1+2*3",
            "(1+2)*3",
            "-A1",
            "A1%",
            "2^3^2",
            "A1&\" \"&B1",
            "A1<>B1",
            "A1>=10",
            "SUM(A1:B2,C3,5)",
            "$A$1+A$1+$A1",
            "A:A",
            "$B:$D",
            "1:3",
            "$2:$5",
            "Data!A1",
            "'My Sheet'!A1:B2",
            "IF(A1>0,\"yes\",\"no\")",
            "IF(A1,,2)",
            "{1,2;3,4}",
            "{\"a\",TRUE;-1.5,#N/A}",
            "\"say \"\"hi\"\"\"",
            "#DIV/0!",
            "TRUE",
            "PI()",
            "1.5E+300",
            "A1#",
            "SUM(A1:INDEX(B:B,5))",
            "LOG10(100)",
            "MyName*2",
            "LET(x,5,x+1)",
        ] {
            assert_eq!(round(src), src, "{src}");
        }
    }

    #[test]
    fn canonical_form() {
        assert_eq!(round("=sum( a1 , b2 )"), "SUM(A1,B2)");
        assert_eq!(round("= 1 +  2"), "1+2");
        assert_eq!(round("true"), "TRUE");
        assert_eq!(round("sheet1!a1"), "Sheet1!A1");
        assert_eq!(round("'data'!a1"), "Data!A1");
        assert_eq!(round("_xlfn.XLOOKUP(A1,B:B,C:C)"), "XLOOKUP(A1,B:B,C:C)");
        assert_eq!(round(".5+1."), "0.5+1");
        assert_eq!(round("@A1"), "A1");
        assert_eq!(round("Missing!A1"), "Missing!A1");
        assert_eq!(round("NOSUCHFN(1)"), "NOSUCHFN(1)");
    }

    #[test]
    fn precedence() {
        fn shape(src: &str) -> String {
            fn go(e: &Expr) -> String {
                match e {
                    Expr::Number(n) => format!("{n}"),
                    Expr::Unary(UnOp::Neg, x) => format!("(-{})", go(x)),
                    Expr::Unary(UnOp::Percent, x) => format!("({}%)", go(x)),
                    Expr::Unary(UnOp::Plus, x) => go(x),
                    Expr::Binary(op, a, b) => format!("({}{}{})", go(a), op.symbol(), go(b)),
                    Expr::Paren(x) => go(x),
                    _ => "?".into(),
                }
            }
            go(&parse_formula(src, &NoSheets).unwrap())
        }
        assert_eq!(shape("1+2*3"), "(1+(2*3))");
        assert_eq!(shape("-2^2"), "((-2)^2)");
        assert_eq!(shape("2^-3"), "(2^(-3))");
        assert_eq!(shape("2^3^2"), "((2^3)^2)");
        assert_eq!(shape("1-2-3"), "((1-2)-3)");
        assert_eq!(shape("1&2+3"), "(1&(2+3))");
        assert_eq!(shape("1=2&3"), "(1=(2&3))");
        assert_eq!(shape("-5%"), "(-(5%))");
        assert_eq!(shape("50%*2"), "((50%)*2)");
        assert_eq!(shape("1<2=3"), "((1<2)=3)");
    }

    #[test]
    fn errors_have_messages() {
        for src in [
            "", "=", "1+", "SUM(1", "(1+2", "1)", "\"open", "A1 B1", "{1,2;3}", "$", "1,2",
        ] {
            assert!(
                parse_formula(src, &NoSheets).is_err(),
                "{src:?} should not parse"
            );
        }
        let e = parse_formula("=PI(1)", &NoSheets).unwrap_err();
        assert!(e.message.contains("PI"), "{}", e.message);
    }

    #[test]
    fn names_that_look_like_cells_are_cells() {
        // LOG10 without parentheses is column LOG, row 10.
        assert!(matches!(
            parse_formula("LOG10", &NoSheets).unwrap(),
            Expr::Cell { .. }
        ));
        assert!(matches!(
            parse_formula("LOG10(5)", &NoSheets).unwrap(),
            Expr::Func(..)
        ));
        // Beyond the last column it is a name.
        assert!(matches!(
            parse_formula("XFE1", &NoSheets).unwrap(),
            Expr::Name(_)
        ));
        assert!(matches!(
            parse_formula("A1048577", &NoSheets).unwrap(),
            Expr::Name(_)
        ));
    }
}
