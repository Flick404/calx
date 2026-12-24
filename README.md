# Calx

A spreadsheet written in Rust: a calculation engine, an `.xlsx` reader and writer, a desktop app and a web app, all in one repository.

**[Try it in your browser](https://flick404.github.io/calx/)**. The whole app runs on your machine as WebAssembly; nothing is uploaded.

![Calx showing an orders sheet with a formula that spills over several cells](docs/screenshot.jpg)

## What it does

- **385 functions**, from `SUM` and `VLOOKUP` to `XLOOKUP`, `LET`, `SUMIFS`, `TEXTSPLIT`, `XIRR` and `NORM.INV`. The [full list](docs/FUNCTIONS.md) is generated from the code.
- **Arrays that spill.** `=SORT(UNIQUE(B2:B25))` fills as many cells as it needs, `H2#` refers to the whole result, and `=SUM(A1:A10*B1:B10)` just works.
- **Recalculates only what an edit affects.** A dependency index finds the formulas downstream of a change. Circular references are detected and reported, not looped on.
- **Reads and writes `.xlsx`**: values, formulas, number formats, fonts, fills, borders, column widths, frozen panes, merged cells and defined names. Also `.csv`.
- **Checked against Excel.** A corpus of 1,298 formulas is evaluated by both programs. Calx gives the same answer for 1,292 of them; the other 6 are deliberate and [listed with reasons](tools/conformance/known_differences.tsv). Files written by Calx open in Excel and recalculate to the same values.
- **A real interface**: in-cell editing with function suggestions, click cells to build a formula, drag to fill a series, copy and paste with references that follow, undo and redo, sort, number formats, colours, borders, light and dark themes.
- **One codebase** for Windows, macOS, Linux and the browser. The engine itself has **no dependencies**.

![Typing a formula in Calx, with a suggestion for XLOOKUP](docs/suggestions.jpg)

## What it does not do (yet)

Calx is version 0.1. It is useful, and it is honest about its edges:

- No charts, pivot tables, conditional formatting, data validation, comments or macros. When a file that has them is opened, Calx says so, and they are not written back.
- 385 functions is most of what everyday sheets use, not everything: the cube, database (`DSUM`…) and complex-number families are missing. An unknown function shows `#NAME?` and its formula text is kept, so nothing is lost on save.
- One typeface; bold is drawn rather than a true bold cut. No printing.
- Recalculation runs on one thread.
- The interface has been tried by hand only in the browser build. The desktop builds compile and pass the automated tests on Windows, macOS and Linux, but have had little hands-on use.

## Get it

Download a build from the [releases page](https://github.com/Flick404/calx/releases), or build it:

```sh
git clone https://github.com/Flick404/calx
cd calx
cargo run --release -p calx-app            # the app
cargo run --release -p calx-app -- book.xlsx
```

On Linux the app needs the usual windowing libraries (`libxkbcommon`, and X11 or Wayland).

The browser version is built with `tools/build-web.sh` (it needs the `wasm32-unknown-unknown` target and `wasm-bindgen-cli`).

## From the command line

```sh
cargo install --path crates/calx-cli

calx-cli eval "=PMT(5%/12, 60, -10000)"          # 188.712336440109
calx-cli show examples/sample.xlsx --sheet Orders --range H1:I7
calx-cli convert book.xlsx sheet.csv
calx-cli verify book.xlsx                         # recalculate and compare with the values stored in the file
calx-cli functions
```

`verify` is a quick way to see how Calx handles one of your own workbooks: it recalculates every formula and reports each cell whose result differs from what the file's author's spreadsheet program had computed.

## As a library

```rust
use calx_core::{Value, Workbook};

let mut wb = Workbook::new();
wb.set_input(0, 0, 0, "1200").unwrap();            // A1
wb.set_input(0, 1, 0, "350.5").unwrap();           // A2
wb.set_input(0, 2, 0, "=SUM(A1:A2)*1.2").unwrap(); // A3
wb.recalc();
assert_eq!(wb.value(0, 2, 0), &Value::Number(1860.6));

wb.set_input(0, 0, 0, "1000").unwrap();            // only A3 is recalculated
wb.recalc();
assert_eq!(wb.value(0, 2, 0), &Value::Number(1620.6));
```

| Crate | What it is |
| --- | --- |
| [`calx-core`](crates/calx-core) | The engine: parser, evaluator, dependency tracking, number formats, undo. No dependencies. |
| [`calx-io`](crates/calx-io) | `.xlsx` and `.csv` reading and writing. |
| [`calx-cli`](crates/calx-cli) | The command-line tool. |
| [`calx-app`](crates/calx-app) | The desktop and web app, built on [egui](https://github.com/emilk/egui). |

## How fast

Measured with `calx-cli bench` on a laptop, on a generated sheet of 100,000 rows and 400,003 formulas (a release build, one thread):

| | |
| --- | --- |
| Recalculate everything | 0.33 s (about 1.2 million formulas a second) |
| Edit a cell that 100,000 formulas depend on | 67 ms |
| Edit a cell that 11 formulas depend on, three of them sums over 100,000 rows | 18 ms |
| Write the sheet as `.xlsx` (7 MB) | 1.0 s |
| Read it back and recalculate | 1.5 s |

Run it yourself; the numbers will differ on your machine.

## How recalculation works

Every edit records the cells it touched. `recalc` walks the dependency index outwards from those cells and flags each formula downstream as out of date, then evaluates them one at a time. If a formula turns out to read a cell that is itself still out of date, its evaluation is set aside, that cell is evaluated first, and it is tried again. An explicit stack does the bookkeeping, so a chain of a million formulas never recurses, and a formula that ends up waiting for itself is a circular reference.

Because the order is discovered while evaluating, formulas that read cells they do not name (`INDIRECT`, `OFFSET`, spilled arrays) need no special treatment. The details are in [`workbook.rs`](crates/calx-core/src/workbook.rs).

## Where Calx deliberately differs

- **It does not turn your text into dates.** `1/2`, `MARCH1` and `SEPT2` stay exactly as typed. Only an unambiguous date with a year (`2026-03-01`, `3/1/2026`, `1 Mar 2026`) becomes a date.
- **Whole numbers stay exact** up to 2^53, rather than being cut to fifteen digits.
- **A circular reference shows `#CIRC!`** in the cells involved.
- `IRR` and `XIRR` keep searching where a plain Newton iteration gives up, and solve to full precision.

Everything else aims to match: operator precedence (`-2^2` is 4), comparison rules, the fifteen-digit treatment of floating point (`0.1+0.2=0.3` is true), the 1900 date system with its phantom leap day, number format codes, and error values.

## Testing

```sh
cargo test --workspace
```

The suite includes the conformance corpus. To re-run the comparison against Excel itself (Windows, with Excel and Python's `openpyxl` installed): `python tools/conformance/run.py`.

## Contributing

Bug reports with a formula or a small file attached are the most useful thing you can send. See [CONTRIBUTING.md](CONTRIBUTING.md).

## How it was made

Calx was written by an AI coding agent (Claude, through Claude Code) in a single session, at the request of this repository's owner, who did not write the code. Judge it by what was checked rather than by who wrote it: the conformance corpus against Excel, the round trip of its files through Excel, and the test suite. If you find a wrong result, please open an issue.

## The name

*Calx* is Latin for a small stone, the kind people once counted with; it is the root of "calculate". It is also the old chemists' word for the oxide left when a metal is heated. A calculator made of rust.

## Licence

MIT or Apache-2.0, at your option.

Calx is an independent project. It is not affiliated with or endorsed by Microsoft; Excel is a trademark of Microsoft Corporation.
