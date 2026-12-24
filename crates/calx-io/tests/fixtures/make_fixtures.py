"""Builds the .xlsx files that tests/fixtures.rs reads. Needs openpyxl.

Run it from anywhere: python make_fixtures.py
"""

import datetime as dt
from pathlib import Path

from openpyxl import Workbook
from openpyxl.styles import Alignment, Border, Color, Font, PatternFill, Side
from openpyxl.workbook.defined_name import DefinedName
from openpyxl.worksheet.formula import ArrayFormula

HERE = Path(__file__).parent


def values():
    wb = Workbook()
    ws = wb.active
    ws.title = "Values"
    rows = [
        42,
        -1.5,
        0.1,
        1e300,
        True,
        False,
        "plain",
        "  spaces  ",
        "a < b & \"c\" > 'd'",
        "two\nlines",
        "żółw 漢字 😀",
        "_x0041_",
        "#DIV/0!",
        dt.date(2024, 2, 29),
        dt.datetime(2024, 2, 29, 18, 0),
        dt.time(6, 0),
    ]
    for i, v in enumerate(rows, 1):
        ws.cell(i, 1, v)
    ws["D20"] = "far"
    wb.save(HERE / "values.xlsx")

    # The same dates stored as ISO text instead of serial numbers.
    wb = Workbook()
    wb.iso_dates = True
    ws = wb.active
    ws["A1"] = dt.date(2024, 2, 29)
    ws["A2"] = dt.datetime(2024, 2, 29, 18, 0)
    wb.save(HERE / "iso_dates.xlsx")


def formulas():
    wb = Workbook()
    a = wb.active
    a.title = "Input"
    b = wb.create_sheet("It's a report")
    for i in range(1, 6):
        a.cell(i, 1, i * 10)
    a["B1"] = "=SUM(A1:A5)"
    a["B2"] = "=AVERAGE($A$1:$A$5)"
    a["B3"] = '=IF(A1>5,"big","small")'
    a["B4"] = "='It''s a report'!A1+1"
    a["B5"] = "=ROUND(Rate*100,1)"
    a["C1"] = ArrayFormula("C1:C5", "=A1:A5*2")
    a["D1"] = "=1/0"
    b["A1"] = "=MAX(Input!A1:A5)"
    b["A2"] = "=COUNT(Tens)"
    b["A3"] = "=NOSUCHFUNCTION(1)"
    wb.defined_names["Rate"] = DefinedName("Rate", attr_text="Input!$A$1")
    wb.defined_names["Tens"] = DefinedName("Tens", attr_text="Input!$A$1:$A$5")
    b.defined_names["Local"] = DefinedName("Local", attr_text="Input!$A$2")
    b.print_area = "A1:B2"
    wb.save(HERE / "formulas.xlsx")


def styles():
    wb = Workbook()
    ws = wb.active
    thin = Side(style="thin")
    red = Side(style="double", color="FFFF0000")
    cells = {
        "A1": dict(font=Font(bold=True)),
        "A2": dict(font=Font(italic=True, underline="single", strike=True)),
        "A3": dict(font=Font(size=18, color="FF0070C0")),
        "A4": dict(font=Font(color=Color(theme=4, tint=0.3999755851924192))),
        "A5": dict(font=Font(color=Color(indexed=10))),
        "B1": dict(fill=PatternFill("solid", fgColor="FFFFFF00")),
        "B2": dict(fill=PatternFill("solid", fgColor=Color(theme=0, tint=-0.249977111117893))),
        "B3": dict(fill=PatternFill("solid", fgColor=Color(theme=5))),
        "B4": dict(fill=PatternFill("lightGrid", fgColor="FFFFFF00")),
        "C1": dict(alignment=Alignment(horizontal="center", vertical="center", wrap_text=True)),
        "C2": dict(alignment=Alignment(horizontal="right", vertical="top")),
        "D1": dict(border=Border(left=thin, right=red, top=Side(style="mediumDashed"), bottom=Side(style="hair"))),
        "E1": dict(number_format="0.00%"),
        "E2": dict(number_format="#,##0.00"),
        "E3": dict(number_format='yyyy-mm-dd "at" hh:mm'),
        "E4": dict(number_format='#,##0.0 "kg";[Red]-#,##0.0 "kg"'),
    }
    for ref, style in cells.items():
        ws[ref] = 1234.5
        for k, v in style.items():
            setattr(ws[ref], k, v)
    # Formatting without a value.
    ws["F1"].fill = PatternFill("solid", fgColor="FF00FF00")
    wb.save(HERE / "styles.xlsx")


def layout():
    wb = Workbook()
    ws = wb.active
    ws.title = "Both"
    ws["A1"] = "merged"
    ws.merge_cells("A1:C2")
    ws.merge_cells("E5:E9")
    ws.column_dimensions["A"].width = 20
    ws.column_dimensions["D"].width = 4.5
    ws.row_dimensions[1].height = 30
    ws.row_dimensions[7].height = 12.75
    ws.freeze_panes = "B3"
    rows = wb.create_sheet("Rows")
    rows.freeze_panes = "A2"
    rows.sheet_view.showGridLines = False
    cols = wb.create_sheet("Cols")
    cols.freeze_panes = "C1"
    wb.save(HERE / "layout.xlsx")


if __name__ == "__main__":
    values()
    formulas()
    styles()
    layout()
