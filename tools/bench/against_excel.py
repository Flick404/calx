"""Time Calx and Microsoft Excel on the same generated sheets.

Windows only: Excel is driven through COM automation, which needs the
`pywin32` package. Excel runs as a hidden instance of its own, and its
calculation settings are put back as they were before it is closed.

For each sheet (`calx-cli bench --help` lists them):

  1. `calx-cli bench` builds the sheet, times Calx on it and saves it.
  2. Excel opens that file, which asks to be recalculated on opening, and
     saves a copy of its own.
  3. Excel is timed on its own copy: opening it, recalculating everything,
     recalculating after single edits (the same cells Calx changed), and
     saving. Recalculation is timed with Excel's usual threads and again
     with one thread, because Calx uses one.
  4. Calx is timed reading both files.

The cells that sum up each sheet are compared between the two programs, so
a row of timings is only printed for work that gave the same answers.

Timings only mean something on a machine that is doing nothing else. If
it cannot be kept idle, `--high-priority` runs both programs ahead of
whatever else is running.

Usage:  python tools/bench/against_excel.py [--repeat 7] [--sheets mixed,lookup,sumifs]
                                            [--rows N] [--dir DIR] [--keep] [--high-priority]
"""

import argparse
import math
import os
import re
import shutil
import statistics
import subprocess
import sys
import tempfile
import time

ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", ".."))
XL_MANUAL, XL_AUTOMATIC, XL_DONE, XLSX = -4135, -4105, 0, 51
TIMING = re.compile(r"^  (.+?)\s{2,}([0-9.]+) ms")
EDIT = re.compile(r"^change (\w+) to (\S+) \((\d+) formulas follow\)$")


def build_calx():
    cargo_bin = os.path.join(os.path.expanduser("~"), ".cargo", "bin")
    env = dict(os.environ)
    env["PATH"] = cargo_bin + os.pathsep + env.get("PATH", "")
    cargo = os.path.join(cargo_bin, "cargo.exe")
    if not os.path.exists(cargo):
        cargo = "cargo"
    built = subprocess.run([cargo, "build", "-q", "--release", "-p", "calx-cli"], cwd=ROOT, env=env)
    if built.returncode != 0:
        sys.exit("could not build calx-cli")
    return os.path.join(ROOT, "target", "release", "calx-cli.exe")


HIGH_PRIORITY = False
PAUSE = 0


def run_calx(exe, args):
    """Runs `calx-cli bench` and returns (times, checks, edits) read from what it prints."""
    flags = subprocess.HIGH_PRIORITY_CLASS if HIGH_PRIORITY else 0
    out = subprocess.run([exe, "bench", *args], capture_output=True, text=True, encoding="utf-8",
                         creationflags=flags)
    if out.returncode != 0:
        sys.exit("calx-cli bench failed:\n" + out.stderr)
    times, checks, edits = {}, {}, []
    for line in out.stdout.splitlines():
        timing = TIMING.match(line)
        if timing:
            label, took = timing.group(1), float(timing.group(2))
            edit = EDIT.match(label)
            if edit:
                edits.append({"cell": edit.group(1), "value": float(edit.group(2)),
                              "follow": int(edit.group(3)), "calx": took})
            else:
                times[label] = took
        elif line.startswith("  check "):
            for pair in line.split()[1:]:
                cell, _, value = pair.partition("=")
                checks[cell] = float(value)
    return times, checks, edits


class Excel:
    """A hidden Excel of its own, closed again on the way out."""

    def __enter__(self):
        import win32com.client

        self.app = app = win32com.client.DispatchEx("Excel.Application")
        app.Visible = False
        app.DisplayAlerts = False
        app.ScreenUpdating = False
        app.EnableEvents = False
        app.AskToUpdateLinks = False
        threads = app.MultiThreadedCalculation
        self.usual = (bool(threads.Enabled), int(threads.ThreadMode), int(threads.ThreadCount))
        if HIGH_PRIORITY:
            import win32api
            import win32con
            import win32process

            _, pid = win32process.GetWindowThreadProcessId(app.Hwnd)
            handle = win32api.OpenProcess(win32con.PROCESS_SET_INFORMATION, False, pid)
            win32process.SetPriorityClass(handle, win32process.HIGH_PRIORITY_CLASS)
            win32api.CloseHandle(handle)
        return self

    def use_threads(self, usual):
        threads = self.app.MultiThreadedCalculation
        enabled, mode, count = self.usual
        if not usual:
            threads.Enabled = False
            return
        threads.Enabled = enabled
        threads.ThreadMode = mode
        if mode == 1:
            threads.ThreadCount = count

    def describe(self):
        enabled, mode, count = self.usual
        if not enabled:
            usual = "one thread"
        elif mode == 0:
            usual = "all %d processors" % os.cpu_count()
        else:
            usual = "%d threads" % count
        return "Excel %s (build %s), usually calculating on %s" % (self.app.Version, self.app.Build, usual)

    def call_cost(self):
        samples = []
        for _ in range(50):
            started = time.perf_counter()
            self.app.CalculationState
            samples.append((time.perf_counter() - started) * 1e3)
        return statistics.median(samples)

    def __exit__(self, *exc):
        app = self.app
        try:
            self.use_threads(True)
            while app.Workbooks.Count:
                app.Workbooks(1).Close(False)
        finally:
            app.Quit()
        return False


def time_excel(xl, calx_file, excel_file, checks, edits, repeat, workdir):
    app = xl.app
    result = {}

    def opened(path):
        started = time.perf_counter()
        book = app.Workbooks.Open(path, 0, False)
        return book, (time.perf_counter() - started) * 1e3

    def clock(action):
        started = time.perf_counter()
        action()
        took = (time.perf_counter() - started) * 1e3
        if app.CalculationState != XL_DONE:
            raise RuntimeError("Excel had not finished calculating when the call returned")
        return took

    # The file Calx wrote: Excel recalculates it while opening.
    samples = []
    for i in range(repeat):
        book, took = opened(calx_file)
        samples.append(took)
        if i + 1 < repeat:
            book.Close(False)
    result["open_calx"] = statistics.median(samples)
    if os.path.exists(excel_file):
        os.remove(excel_file)
    book.SaveAs(excel_file, XLSX)
    book.Close(False)

    # Excel's own copy: its results are stored, so opening does not recalculate.
    samples = []
    for i in range(repeat):
        book, took = opened(excel_file)
        samples.append(took)
        if i + 1 < repeat:
            book.Close(False)
    result["open_own"] = statistics.median(samples)

    sheet = book.Worksheets(1)
    app.Calculation = XL_MANUAL
    result["first"] = clock(app.CalculateFull)
    result["disagree"] = []
    for cell, want in checks.items():
        got = sheet.Range(cell).Value2
        if not isinstance(got, (int, float)) or not math.isclose(got, want, rel_tol=1e-9, abs_tol=1e-9):
            result["disagree"].append("%s: Calx %r, Excel %r" % (cell, want, got))

    def rest():
        if PAUSE:
            time.sleep(PAUSE / 1e3)

    def recalculate():
        samples = []
        for _ in range(repeat):
            rest()
            samples.append(clock(app.CalculateFull))
        return statistics.median(samples)

    def change(offset):
        """Changes each input `repeat` times; returns [(median, did the sheet follow?)]."""
        watch = sheet.Range(next(iter(checks)))
        out = []
        for edit in edits:
            cell = sheet.Range(edit["cell"])
            samples, followed, last = [], True, watch.Value2
            for i in range(repeat):
                rest()
                started = time.perf_counter()
                cell.Value2 = edit["value"] + offset + i
                app.Calculate()
                samples.append((time.perf_counter() - started) * 1e3)
                now = watch.Value2
                followed = followed and now != last
                last = now
            out.append((statistics.median(samples), followed))
        return out

    result["full"] = recalculate()
    result["edits"] = change(0)
    xl.use_threads(False)
    try:
        result["full_one"] = recalculate()
        result["edits_one"] = change(repeat)
    finally:
        xl.use_threads(True)

    app.Calculation = XL_AUTOMATIC
    samples = []
    for i in range(repeat):
        path = os.path.join(workdir, "excel_save_%d.xlsx" % i)
        if os.path.exists(path):
            os.remove(path)
        samples.append(clock(lambda: book.SaveAs(path, XLSX)))
    result["save"] = statistics.median(samples)
    book.Close(False)
    return result


def show(took):
    if took is None:
        return "-"
    if took >= 1000:
        return "%.2f s" % (took / 1000)
    if took >= 10:
        return "%.0f ms" % took
    return "%.2f ms" % took


def verdict(calx, excel):
    if calx is None or excel is None:
        return ""
    if calx <= excel:
        return "Calx %.1fx quicker" % (excel / calx)
    return "Excel %.1fx quicker" % (calx / excel)


def main():
    parser = argparse.ArgumentParser(description="Time Calx and Excel on the same sheets.")
    parser.add_argument("--repeat", type=int, default=7)
    parser.add_argument("--sheets", default="mixed,lookup,sumifs")
    parser.add_argument("--rows", type=int, help="rows for every sheet (default: each sheet's own)")
    parser.add_argument("--dir", help="where to put the workbooks (default: a temporary folder)")
    parser.add_argument("--keep", action="store_true", help="keep the workbooks")
    parser.add_argument("--high-priority", action="store_true",
                        help="run both programs at high priority (for a machine that is busy)")
    parser.add_argument("--pause", type=int, default=0, metavar="MS",
                        help="let both programs sit idle this long before each timed recalculation")
    args = parser.parse_args()
    global HIGH_PRIORITY, PAUSE
    HIGH_PRIORITY = args.high_priority
    PAUSE = args.pause

    exe = build_calx()
    workdir = os.path.abspath(args.dir) if args.dir else tempfile.mkdtemp(prefix="calx_bench_")
    os.makedirs(workdir, exist_ok=True)

    with Excel() as xl:
        print(xl.describe())
        print("%d logical processors; one call into Excel costs about %.2f ms; medians of %d runs%s"
              % (os.cpu_count(), xl.call_cost(), args.repeat,
                 ", each after %d ms of rest" % args.pause if args.pause else ""))
        for kind in args.sheets.split(","):
            calx_file = os.path.join(workdir, "%s_calx.xlsx" % kind)
            excel_file = os.path.join(workdir, "%s_excel.xlsx" % kind)
            options = ["--sheet", kind, "--repeat", str(args.repeat), "--save", calx_file]
            if args.pause:
                options += ["--pause", str(args.pause)]
            if args.rows:
                options.insert(0, str(args.rows))
            calx, checks, edits = run_calx(exe, options)
            excel = time_excel(xl, calx_file, excel_file, checks, edits, args.repeat, workdir)
            read_own, _, _ = run_calx(exe, ["--read", calx_file, "--repeat", str(args.repeat)])
            read_excel, _, _ = run_calx(exe, ["--read", excel_file, "--repeat", str(args.repeat)])

            rows = [("recalculate everything", calx.get("recalculate everything"),
                     excel["full"], excel["full_one"])]
            for edit, usual, one in zip(edits, excel["edits"], excel["edits_one"]):
                label = "change %s (%d formulas follow)" % (edit["cell"], edit["follow"])
                if not (usual[1] and one[1]):
                    label += " [Excel's sheet did not change]"
                rows.append((label, edit["calx"], usual[0], one[0]))
            rows.append(("open the file Calx saved, recalculating",
                         read_own.get("read the file and recalculate"), excel["open_calx"], None))
            rows.append(("open the file Excel saved",
                         read_excel.get("read the file and recalculate"), excel["open_own"], None))
            rows.append(("save", calx.get("write .xlsx"), excel["save"], None))

            print()
            print("%s sheet" % kind)
            print("  %-46s%10s%10s%16s   %s" % ("", "Calx", "Excel", "Excel, 1 thread", ""))
            for label, ours, theirs, theirs_one in rows:
                print("  %-46s%10s%10s%16s   %s"
                      % (label, show(ours), show(theirs), show(theirs_one), verdict(ours, theirs)))
            again = read_excel.get("of that, the recalculation")
            if again is not None:
                print("  (Calx recalculates whatever it opens: %s of its time on Excel's file; "
                      "Excel trusts the results stored in a file it saved)" % show(again))
            if excel["disagree"]:
                print("  RESULTS DIFFER: " + "; ".join(excel["disagree"]))
            else:
                print("  both programs got the same %s" % ", ".join(checks))

    if not args.keep and not args.dir:
        shutil.rmtree(workdir, ignore_errors=True)


if __name__ == "__main__":
    main()
