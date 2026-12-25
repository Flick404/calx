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

Calx is version 0.2. It is useful, and it is honest about its edges:

- No charts, pivot tables, conditional formatting, data validation, comments or macros. When a file that has them is opened, Calx says so, and they are not written back.
- 385 functions is most of what everyday sheets use, not everything: the cube, database (`DSUM`…) and complex-number families are missing. An unknown function shows `#NAME?` and its formula text is kept, so nothing is lost on save.
- One typeface; bold is drawn rather than a true bold cut. No printing.
- Saving a large workbook takes about twice as long as it does in Excel.
- Only long columns of filled-down formulas are recalculated on all cores; other formulas run on one thread.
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

Calx and Excel were timed on the same three generated workbooks, on one laptop (24 cores; Excel 16.0, build 20625, calculating on all 32 threads), one program straight after the other. Both gave the same results in every case.

Recalculating over and over, each run straight after the last:

| What is recalculated | Calx | Excel | |
| --- | --- | --- | --- |
| 400,003 formulas: arithmetic, `IF`, text and a running total | 0.62 ms | 14 ms | 22 times quicker |
| The same, after a cell 100,000 formulas depend on changed | 0.59 ms | 9.0 ms | 15 times quicker |
| The same, after a cell 11 formulas depend on changed | 0.14 ms | 5.4 ms | 40 times quicker |
| 40,002 exact-match lookups into a 20,000-row table | 1.2 ms | 55 ms | 47 times quicker |
| The same, after one value in the table changed | 1.3 ms | 57 ms | 44 times quicker |
| 601 `SUMIFS`, `COUNTIFS` and `AVERAGEIFS` over 100,000 rows | 3.5 ms | 116 ms | 33 times quicker |
| The same, after one amount changed | 3.3 ms | 104 ms | 32 times quicker |

One recalculation after both programs have sat idle for a tenth of a second, which is how an edit made by a person finds them:

| What is recalculated | Calx | Excel | |
| --- | --- | --- | --- |
| 400,003 formulas: arithmetic, `IF`, text and a running total | 1.7 ms | 21 ms | 12 times quicker |
| The same, after a cell 100,000 formulas depend on changed | 1.1 ms | 15 ms | 14 times quicker |
| The same, after a cell 11 formulas depend on changed | 0.81 ms | 8.2 ms | 10 times quicker |
| 40,002 exact-match lookups into a 20,000-row table | 2.8 ms | 41 ms | 15 times quicker |
| The same, after one value in the table changed | 2.8 ms | 43 ms | 15 times quicker |
| 601 `SUMIFS`, `COUNTIFS` and `AVERAGEIFS` over 100,000 rows | 6.1 ms | 89 ms | 15 times quicker |
| The same, after one amount changed | 5.4 ms | 80 ms | 15 times quicker |

How these were measured, and what to make of them:

- Each figure is the median of 15 runs, from one pass of `python tools/bench/against_excel.py` for the first table and one with `--pause 100` for the second. The script runs on any Windows machine with Excel; `calx-cli bench` times Calx alone. The numbers will differ on your machine.
- The second table is the one that matches a person typing. A processor that has been idle takes a fraction of a millisecond to get going and has to fetch the sheet from memory again. That is most of the time Calx needs on these sheets and a small part of Excel's, so the less there is to recalculate, the more it counts.
- Times this short move from one pass of the script to the next. While this was being tuned, the second row of the first table came out anywhere between 0.3 and 0.8 ms (12 to 28 times quicker), and once, with other programs busy, the first row took 1.3 ms instead of 0.6.
- The sheets are the kind bulk recalculation is made for: long columns of filled-down formulas. Formulas that are not part of such a column are evaluated one at a time, at about two million a second.
- Files are another matter. Calx opens the 400,003-formula workbook (7 MB) as Excel saved it in 0.59 s where Excel takes 0.68 s, and saves it in 0.83 s where Excel takes 0.46 s.
- Calx uses three quarters of the logical processors on x86 machines (all of them elsewhere); set `CALX_THREADS` to choose the number.

## How recalculation works

Every edit records the cells it touched. `recalc` finds the formulas downstream of those cells, then evaluates them. If a formula turns out to read a cell that is itself still out of date, its evaluation is set aside, that cell is evaluated first, and it is tried again. An explicit stack does the bookkeeping, so a chain of a million formulas never recurses, and a formula that ends up waiting for itself is a circular reference. Because the order is discovered while evaluating, formulas that read cells they do not name (`INDIRECT`, `OFFSET`, spilled arrays) need no special treatment.

Long columns are not evaluated a cell at a time, though. A column of formulas that were filled down is one formula as far as its shape goes, so Calx treats such a run of cells as a single *group*:

- The formula is compiled once into a short program that works on a block of rows at a time. Where a block holds nothing but numbers, the arithmetic runs over plain arrays; everything else goes, element by element, through the very functions the ordinary evaluator uses. A group therefore gives exactly what its cells would give one by one, and a test suite holds it to that.
- Blocks do not depend on one another, so they are worked out on all cores. A column that reads its own earlier rows, such as a running total, runs from the top down instead.
- Each column a group reads is kept as a packed mirror of the cells: numbers in one array, each distinct piece of text once. `SUM`, the `SUMIFS` family and exact-match lookups read these mirrors as well, which is why a lookup does not walk the table and a `SUMIFS` visits only the rows that hold the text it asks for.
- An edit marks a span of a group's rows as out of date, not each cell, so changing a cell that a hundred thousand formulas depend on costs about the same as the recalculation itself.
- Cells are stored column by column, so a group writes its results straight into its column, each core its own stretch. A column of numbers is compared with its mirror first, and cells that already hold the result are not touched.
- A column that reads another filled-down column carries that column's formula inside its own program. Neither then waits for the other, and several columns are handed to the cores in one go: first what something else is waiting for, then the rest.
- A running total has to be added from the top down, so one core adds while the others work on the other columns, and its cells are written by all of them afterwards. When a whole column is recalculated, the other cores also add its blocks ahead of that one, each starting from the total that stood above its block before; a block's sums stand only if the total above it comes out as that again. Either way the additions are the same ones in the same order.
- Formulas that each read a whole column, such as a `SUM` over a hundred thousand rows, are evaluated side by side, beside the groups.

Whatever a program cannot express (ranges that grow with the row, array results, volatile functions) is left to the one-at-a-time evaluator. The details are in [`workbook.rs`](crates/calx-core/src/workbook.rs) and [`bulk.rs`](crates/calx-core/src/bulk.rs).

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
