# Changelog

## 0.3.0

Recalculation is quicker again, most of all on sheets whose columns feed each other; the results are the same.

- Cells are stored column by column. A group of filled-down formulas writes its results straight into its column, each core its own stretch, and a column of numbers is compared with its packed mirror first, so cells that already hold the result are not touched.
- Columns that feed each other no longer wait for each other: a formula that reads another filled-down column carries that column's formula inside its own program, and several columns are handed to the cores in one go.
- Running totals: one core adds while the others work on the other columns, the cells are written by all of them, and when a whole column is recalculated the other cores add its blocks ahead, each block standing only if the total above it comes out as before.
- Formulas that read whole columns are evaluated side by side, beside the groups.
- The thread pool hands work over without a lock, starts large items first, wakes sleeping threads only while there is work for them and lets idle ones sleep after 0.4 ms instead of 3. It uses three quarters of the logical processors on x86 (all of them elsewhere); `CALX_THREADS` sets the number.
- Timed against Excel on the same files (see the README). Run after run: 22 to 47 times quicker on six of the seven recalculations measured, 15 times on the seventh; the mixed sheet, which stood at 3.7 times in 0.2.0, is at 22. One recalculation after both programs have been idle: 10 to 15 times quicker. Saving a large workbook is still nearly twice as slow as in Excel.
- `calx-cli bench --trace` shows where a full recalculation spends its time and `--pause <ms>` times it from rest; `tools/bench/against_excel.py` takes `--pause` and `--high-priority`.
- For users of the library: `Workbook::cell` and `Sheet::cell` now return a view of a cell (`Cell<'_>`, with `value: &Value` and `formula: Option<&Formula>`) instead of a reference to a stored one.
- The demo page has a link preview (title, description and picture) when its address is shared.

## 0.2.0

Recalculation is far quicker; the results are the same.

- Long columns of filled-down formulas are recalculated in bulk: the formula is compiled once and run over a block of rows at a time, on all cores. A test suite holds this to cell-by-cell results over 117 formula shapes and random edits.
- `SUM`, `AVERAGE`, the `SUMIFS` family and exact-match lookups (`VLOOKUP`, `MATCH`, `XLOOKUP`) read packed mirrors of the columns instead of walking the cells: a lookup no longer scans the table, and a conditional sum visits only the rows that hold the text it asks for.
- An edit marks a span of rows as out of date rather than each cell, and a large range hands out its readers once, which removes a slowdown that grew with the square of the sheet when many cells changed at once.
- Turning a number into text and `ROUND` take a quick exact path.
- Timed against Excel on the same files (see the README): 24 to 39 times quicker on lookups and conditional sums, 3.7 to 9 times quicker on a mixed sheet. Saving a large workbook is still about twice as slow as in Excel.
- `calx-cli bench` has two more sheets (`--sheet lookup`, `--sheet sumifs`) and `--repeat`, `--save`, `--read`; `tools/bench/against_excel.py` runs the comparison.
- `Workbook::set_group_min` sets how long a run of formulas has to be to be recalculated in bulk (0 turns it off).

## 0.1.0

The first release.

- Calculation engine with 385 functions, arrays that spill, `LET`, defined names, and incremental recalculation with circular-reference detection.
- Number formats: the format-code notation `.xlsx` files use, including dates, fractions, sections, conditions and colours.
- `.xlsx` and `.csv` reading and writing.
- Desktop app for Windows, macOS and Linux, and the same app for the browser.
- Command-line tool: `eval`, `show`, `convert`, `recalc`, `verify`, `functions`, `bench`.
- Conformance corpus of 1,298 formulas checked against Excel, with 6 documented differences.
