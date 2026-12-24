"""Compare Calx's results with a reference spreadsheet program.

Steps:
  1. Run the `dump` example to evaluate the corpus with Calx.
  2. Write the same fixtures and formulas into an .xlsx file with openpyxl.
  3. Have the reference program (Microsoft Excel, through COM automation on
     Windows) open the file, recalculate and save it.
  4. Read the saved values back and compare.

The reference results are written to
`crates/calx-core/tests/data/reference_results.tsv`, where a Rust test
checks them on every platform, so the comparison itself only has to be
re-run when the corpus changes.

Usage:  python tools/conformance/run.py [--keep]
"""

import json
import math
import os
import subprocess
import sys
import tempfile

from openpyxl import Workbook, load_workbook
from openpyxl.worksheet.formula import ArrayFormula

ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", ".."))
CORPUS = os.path.join(ROOT, "tools", "conformance", "corpus.tsv")
RESULTS = os.path.join(ROOT, "crates", "calx-core", "tests", "data", "reference_results.tsv")

POWERSHELL = r"""
param([string]$In, [string]$Out)
$ErrorActionPreference = 'Stop'
$xl = New-Object -ComObject Excel.Application
try {
    $xl.Visible = $false
    $xl.DisplayAlerts = $false
    $xl.AskToUpdateLinks = $false
    $wb = $xl.Workbooks.Open($In)
    $xl.CalculateFull()
    $wb.SaveAs($Out, 51)
    $wb.Close($false)
    Write-Output "OK"
} finally {
    $xl.Quit()
    [void][System.Runtime.InteropServices.Marshal]::ReleaseComObject($xl)
}
"""


def run_calx():
    env = dict(os.environ)
    cargo_bin = os.path.join(os.path.expanduser("~"), ".cargo", "bin")
    env["PATH"] = cargo_bin + os.pathsep + env.get("PATH", "")
    cargo = os.path.join(cargo_bin, "cargo.exe" if os.name == "nt" else "cargo")
    if not os.path.exists(cargo):
        cargo = "cargo"
    out = subprocess.run(
        [cargo, "run", "-q", "--release", "-p", "calx-core", "--example", "dump", "--", CORPUS],
        cwd=ROOT, env=env, capture_output=True, text=True, encoding="utf-8",
    )
    if out.returncode != 0:
        sys.exit("calx dump failed:\n" + out.stderr)
    return [json.loads(line) for line in out.stdout.splitlines() if line.strip()]


def write_workbook(path, fixtures, formulas):
    wb = Workbook()
    ws = wb.active
    ws.title = "T"
    sheets = {"T": ws}
    for fx in fixtures:
        sheet = sheets.get(fx["sheet"]) or wb.create_sheet(fx["sheet"])
        sheets[fx["sheet"]] = sheet
        cell = sheet[fx["cell"]]
        if fx["t"] == "z":
            continue
        cell.value = fx["v"]
        if fx["t"] == "e":
            cell.data_type = "e"
        elif fx["t"] == "s":
            cell.data_type = "s"
        if fx["fmt"] != "General":
            cell.number_format = fx["fmt"]
    for f in formulas:
        ref = "A%d" % f["row"]
        if f["src"].startswith("~"):
            ws[ref] = "=" + f["xlsx"]
        else:
            ws[ref] = ArrayFormula(ref, "=" + f["xlsx"])
    wb.save(path)


def run_reference(src, dst):
    script = os.path.join(tempfile.gettempdir(), "calx_conformance.ps1")
    with open(script, "w", encoding="utf-8") as fh:
        fh.write(POWERSHELL)
    out = subprocess.run(
        ["powershell", "-NoProfile", "-ExecutionPolicy", "Bypass", "-File", script, "-In", src, "-Out", dst],
        capture_output=True, text=True,
    )
    return out.returncode == 0 and "OK" in out.stdout, (out.stdout + out.stderr).strip()


def evaluate(formulas, fixtures, workdir, depth=0):
    """Returns {row: value}. Splits the batch when the reference program rejects it."""
    src = os.path.join(workdir, "in_%d_%d.xlsx" % (depth, formulas[0]["row"]))
    dst = os.path.join(workdir, "out_%d_%d.xlsx" % (depth, formulas[0]["row"]))
    write_workbook(src, fixtures, formulas)
    if os.path.exists(dst):
        os.remove(dst)
    ok, message = run_reference(src, dst)
    if ok and os.path.exists(dst):
        book = load_workbook(dst, data_only=True)
        ws = book["T"]
        return {f["row"]: ws["A%d" % f["row"]].value for f in formulas}
    if len(formulas) == 1:
        print("  rejected by the reference program:", formulas[0]["src"], "|", message[:120])
        return {formulas[0]["row"]: "<rejected>"}
    mid = len(formulas) // 2
    out = evaluate(formulas[:mid], fixtures, workdir, depth + 1)
    out.update(evaluate(formulas[mid:], fixtures, workdir, depth + 1))
    return out


def typed(v):
    """(type, value) for a value read back from the reference file."""
    if v is None:
        return ("s", "")
    if isinstance(v, bool):
        return ("b", v)
    if isinstance(v, (int, float)):
        return ("n", float(v))
    if isinstance(v, str) and v.startswith("#") and v.rstrip("!?").replace("/", "").isupper():
        return ("e", v)
    if hasattr(v, "isoformat"):
        return ("s", v.isoformat())
    return ("s", str(v))


def same(calx, ref):
    ct, cv = calx["t"], calx["v"]
    rt, rv = ref
    if ct == "z":
        ct, cv = "s", ""
    if ct != rt:
        return False
    if ct == "n":
        if cv == rv:
            return True
        return math.isclose(cv, rv, rel_tol=1e-9, abs_tol=1e-11)
    return cv == rv


def show(t, v):
    if t == "n":
        return repr(float(v))
    if t == "b":
        return "TRUE" if v else "FALSE"
    return str(v)


def main():
    keep = "--keep" in sys.argv
    records = run_calx()
    fixtures = [r for r in records if r["k"] == "fx"]
    formulas = [r for r in records if r["k"] == "f"]
    bad = [r for r in records if r["k"] == "bad"]
    for b in bad:
        print("  Calx could not parse:", b["src"])
    workdir = tempfile.mkdtemp(prefix="calx_conf_")
    print("%d formulas, %d fixture cells; working in %s" % (len(formulas), len(fixtures), workdir))
    reference = evaluate(formulas, fixtures, workdir)

    mismatches = []
    lines = []
    for f in formulas:
        raw = reference[f["row"]]
        if raw == "<rejected>":
            lines.append("%s\tx\t" % f["src"])
            continue
        ref = typed(raw)
        lines.append("%s\t%s\t%s" % (f["src"], ref[0], show(*ref).replace("\n", "\\n")))
        if not same(f, ref):
            mismatches.append((f, ref))

    os.makedirs(os.path.dirname(RESULTS), exist_ok=True)
    with open(RESULTS, "w", encoding="utf-8", newline="\n") as fh:
        fh.write("# formula<TAB>type<TAB>value as computed by the reference program\n")
        fh.write("# types: n number, s text, b logical, e error, x rejected by the reference program\n")
        fh.write("\n".join(lines) + "\n")

    print("\n%d of %d agree" % (len(formulas) - len(mismatches), len(formulas)))
    for f, ref in mismatches:
        cv = "" if f["t"] == "z" else show(f["t"], f["v"])
        print("  DIFF %-60s calx=%s(%s)  ref=%s(%s)" % (f["src"][:60], f["t"], cv, ref[0], show(*ref)))
    if not keep:
        for name in os.listdir(workdir):
            os.remove(os.path.join(workdir, name))
        os.rmdir(workdir)


if __name__ == "__main__":
    main()
