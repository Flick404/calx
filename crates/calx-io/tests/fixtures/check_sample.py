"""Checks a workbook written by calx-io with openpyxl. Run by hand:

    cargo test -p calx-io --test sample
    python check_sample.py <target>/tmp/calx_sample.xlsx

The workbook is the one tests/sample.rs builds.
"""

import datetime as dt
import sys

from openpyxl import load_workbook

path = sys.argv[1]
formulas = load_workbook(path)
results = load_workbook(path, data_only=True)
failures = 0
checks = 0


def check(what, got, want):
    global failures, checks
    checks += 1
    if got != want:
        failures += 1
        print(f"FAIL {what}: got {got!r}, expected {want!r}")


check("sheets", formulas.sheetnames, ["Data", "It's <2> & more"])
data, other = formulas.worksheets
rdata, rother = results.worksheets

for ref, want in {
    "A1": 10,
    "A2": 20.25,
    "A3": -0.1,
    "A4": 1e-300,
    "A5": True,
    "A6": "#N/A",
    "A7": "plain",
    "A8": "  outer spaces ",
    "A9": "<tag> & \"quotes\" 'single'",
    "A10": "two\nlines",
    "A11": "żółw 漢字 😀",
    "A12": dt.datetime(2024, 2, 29),
}.items():
    check(ref, data[ref].value, want)

for ref, formula, result in [
    ("B1", "=SUM(A1:A3)", 30.15),
    ("B2", '=IF(A1>5,"<big>","small")', "<big>"),
    ("B3", "='It''s <2> & more'!A1*2", 14),
    ("B4", "=1/0", "#DIV/0!"),
    ("B5", "=A1>5", True),
    ("B6", "=Rate*2", 20),
]:
    check(f"{ref} formula", data[ref].value, formula)
    got = rdata[ref].value
    check(f"{ref} result", round(got, 9) if isinstance(got, float) else got, result)

for ref, area, text, result in [("C1", "C1:C3", "=A1:A3*2", 20), ("D1", "D1", "=SUM(A1:A3*2)", 60.3)]:
    check(f"{ref} array", (data[ref].value.ref, data[ref].value.text), (area, text))
    check(f"{ref} result", round(rdata[ref].value, 9), result)
check("spilled", [rdata["C2"].value, rdata["C3"].value], [40.5, -0.2])

s = data["E1"]
check("bold italic", (s.font.b, s.font.i, s.font.u, s.font.strike), (True, True, "single", True))
check("size and colour", (s.font.sz, s.font.color.rgb), (14, "FF0070C0"))
check("fill", (s.fill.fill_type, s.fill.fgColor.rgb), ("solid", "FFFFFF00"))
check("alignment", (s.alignment.horizontal, s.alignment.vertical, s.alignment.wrap_text), ("center", "center", True))
b = s.border
check("borders", [b.left.style, b.right.style, b.top.style, b.bottom.style], ["thin", "double", "dashed", None])
check("border colour", b.right.color.rgb, "FFFF0000")
check("custom format", data["E2"].number_format, '#,##0.0 "kg"')
check("built-in format", data["E3"].number_format, "0.00%")
check("date format", data["A12"].number_format, "yyyy-mm-dd")
check("default style", (data["A1"].style_id, data["A1"].font.name, data["A1"].font.sz), (0, "Calibri", 11))

check("width", round(data.column_dimensions["B"].width * 7 + 5), 150)
check("height", data.row_dimensions[2].height, 30)
check("panes", data.freeze_panes, "B3")
check("merges", [str(m) for m in data.merged_cells.ranges], ["F1:G2"])
check("grid lines", (data.sheet_view.showGridLines is not False, other.sheet_view.showGridLines), (True, False))
check("names", {k: v.attr_text for k, v in formulas.defined_names.items()}, {"Rate": "Data!$A$1"})

print(f"{checks - failures} of {checks} checks passed")
sys.exit(failures > 0)
