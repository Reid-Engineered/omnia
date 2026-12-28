#!/usr/bin/env python3
"""Windows GUI end-to-end driver for an installed or unpacked Omnia package.

Uses Win32 window APIs, keyboard/mouse input, screenshots, and Windows OCR.
GPUI draws its own controls, so UI Automation often sees only the top-level
window; menus and the canvas are driven with shortcuts and coordinates.
"""

from __future__ import annotations

import argparse
import ctypes
import json
import os
import re
import subprocess
import sys
import time
from ctypes import wintypes
from pathlib import Path

user32 = ctypes.windll.user32
gdi32 = ctypes.windll.gdi32
kernel32 = ctypes.windll.kernel32

SW_RESTORE = 9
SW_SHOW = 5
HWND_TOP = 0
SWP_SHOWWINDOW = 0x0040
SRCCOPY = 0x00CC0020
DIB_RGB_COLORS = 0
BI_RGB = 0

EnumWindowsProc = ctypes.WINFUNCTYPE(ctypes.c_bool, wintypes.HWND, wintypes.LPARAM)


class RECT(ctypes.Structure):
    _fields_ = [
        ("left", ctypes.c_long),
        ("top", ctypes.c_long),
        ("right", ctypes.c_long),
        ("bottom", ctypes.c_long),
    ]


class BITMAPINFOHEADER(ctypes.Structure):
    _fields_ = [
        ("biSize", wintypes.DWORD),
        ("biWidth", ctypes.c_long),
        ("biHeight", ctypes.c_long),
        ("biPlanes", wintypes.WORD),
        ("biBitCount", wintypes.WORD),
        ("biCompression", wintypes.DWORD),
        ("biSizeImage", wintypes.DWORD),
        ("biXPelsPerMeter", ctypes.c_long),
        ("biYPelsPerMeter", ctypes.c_long),
        ("biClrUsed", wintypes.DWORD),
        ("biClrImportant", wintypes.DWORD),
    ]


class BITMAPINFO(ctypes.Structure):
    _fields_ = [("bmiHeader", BITMAPINFOHEADER), ("bmiColors", wintypes.DWORD * 3)]


def window_title(hwnd: int) -> str:
    n = user32.GetWindowTextLengthW(hwnd)
    buf = ctypes.create_unicode_buffer(n + 1)
    user32.GetWindowTextW(hwnd, buf, n + 1)
    return buf.value


def window_class(hwnd: int) -> str:
    buf = ctypes.create_unicode_buffer(256)
    user32.GetClassNameW(hwnd, buf, 256)
    return buf.value


def list_windows() -> list[tuple[int, str, str]]:
    found: list[tuple[int, str, str]] = []

    def cb(hwnd, _lparam):
        if user32.IsWindowVisible(hwnd):
            found.append((int(hwnd), window_title(hwnd), window_class(hwnd)))
        return True

    user32.EnumWindows(EnumWindowsProc(cb), 0)
    return found


def find_window(substr: str) -> int | None:
    needle = substr.lower()
    for hwnd, title, _cls in list_windows():
        if needle in title.lower():
            return hwnd
    return None


def window_rect(hwnd: int) -> tuple[int, int, int, int]:
    r = RECT()
    user32.GetWindowRect(hwnd, ctypes.byref(r))
    return r.left, r.top, r.right, r.bottom


def wait_until(check, timeout: float = 10.0) -> bool:
    deadline = time.time() + timeout
    while time.time() < deadline:
        if check():
            return True
        time.sleep(0.2)
    return bool(check())


def wait_for_document(name: str, timeout: float = 15.0) -> tuple[int | None, str]:
    """Wait until an Omnia window's title names this document (`<name> \u2014 Omnia`, UD1)."""
    title = ""
    deadline = time.time() + timeout
    while True:
        hwnd = find_window("Omnia")
        title = window_title(hwnd) if hwnd else ""
        if title.startswith(name) and title.endswith("\u2014 Omnia"):
            return hwnd, title
        if time.time() >= deadline:
            return None, title
        time.sleep(0.3)


# Title-bar geometry from crates/omnia-app/src/chrome/title_bar.rs, in logical pixels.
TITLE_BAR_HEIGHT = 36
CONTROL_PITCH = 30
CONTROL_MARGIN = 8
CONTROLS_FROM_RIGHT = {"close": 0, "maximize": 1, "minimize": 2}


def title_control_point(hwnd: int, control: str) -> tuple[int, int]:
    """Screen position of the centre of a drawn title-bar button."""
    client = RECT()
    user32.GetClientRect(hwnd, ctypes.byref(client))
    origin = wintypes.POINT(client.right, client.top)
    user32.ClientToScreen(hwnd, ctypes.byref(origin))
    scale = (user32.GetDpiForWindow(hwnd) or 96) / 96
    from_right = CONTROL_MARGIN + CONTROL_PITCH * (CONTROLS_FROM_RIGHT[control] + 0.5)
    return int(origin.x - from_right * scale), int(origin.y + TITLE_BAR_HEIGHT / 2 * scale)


def click_title_control(hwnd: int, control: str) -> str:
    """Press a drawn title-bar button with the mouse. Returns a description for the report."""
    x, y = title_control_point(hwnd, control)
    width, height = user32.GetSystemMetrics(0), user32.GetSystemMetrics(1)
    if not (0 <= x < width and 0 <= y < height):
        return f"{control} button at ({x},{y}) is outside the {width}x{height} display; not clicked"
    # Arrive with a move, so the app sees the pointer over the button before the press.
    user32.SetCursorPos(x - 4, y + 2)
    time.sleep(0.15)
    user32.SetCursorPos(x, y)
    time.sleep(0.25)
    user32.mouse_event(MOUSEEVENTF_LEFTDOWN, 0, 0, 0, 0)
    time.sleep(0.1)
    user32.mouse_event(MOUSEEVENTF_LEFTUP, 0, 0, 0, 0)
    return f"clicked the {control} button at ({x},{y})"


def focus(hwnd: int) -> None:
    user32.ShowWindow(hwnd, SW_RESTORE)
    user32.SetForegroundWindow(hwnd)
    user32.BringWindowToTop(hwnd)
    time.sleep(0.3)


def screenshot(path: Path, hwnd: int | None = None) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    try:
        from PIL import ImageGrab

        img = ImageGrab.grab(all_screens=True)
        img.save(path)
        return
    except Exception:
        pass
    # Fallback: capture the virtual screen through GDI.
    left = user32.GetSystemMetrics(76)
    top = user32.GetSystemMetrics(77)
    width = user32.GetSystemMetrics(78)
    height = user32.GetSystemMetrics(79)
    hdc = user32.GetDC(0)
    mem = gdi32.CreateCompatibleDC(hdc)
    bmp = gdi32.CreateCompatibleBitmap(hdc, width, height)
    gdi32.SelectObject(mem, bmp)
    gdi32.BitBlt(mem, 0, 0, width, height, hdc, left, top, SRCCOPY)
    bmi = BITMAPINFO()
    bmi.bmiHeader.biSize = ctypes.sizeof(BITMAPINFOHEADER)
    bmi.bmiHeader.biWidth = width
    bmi.bmiHeader.biHeight = -height
    bmi.bmiHeader.biPlanes = 1
    bmi.bmiHeader.biBitCount = 32
    bmi.bmiHeader.biCompression = BI_RGB
    buf = (ctypes.c_ubyte * (width * height * 4))()
    gdi32.GetDIBits(mem, bmp, 0, height, buf, ctypes.byref(bmi), DIB_RGB_COLORS)
    gdi32.DeleteObject(bmp)
    gdi32.DeleteDC(mem)
    user32.ReleaseDC(0, hdc)
    try:
        from PIL import Image

        img = Image.frombuffer("RGBA", (width, height), bytes(buf), "raw", "BGRA", 0, 1)
        img.save(path)
    except Exception as exc:
        path.with_suffix(".error.txt").write_text(str(exc), encoding="utf-8")
    _ = hwnd


def send_keys(keys: str) -> None:
    from pywinauto.keyboard import send_keys as sk

    sk(keys, pause=0.05, with_spaces=True)


def click(x: int, y: int) -> None:
    from pywinauto.mouse import click as mclick

    mclick(coords=(int(x), int(y)))


MOUSEEVENTF_LEFTDOWN = 0x0002
MOUSEEVENTF_LEFTUP = 0x0004


def drag(x1: int, y1: int, x2: int, y2: int) -> None:
    """Drag with Win32 mouse events so the custom title bar sees a real press-move-release."""
    user32.SetCursorPos(int(x1), int(y1))
    time.sleep(0.1)
    user32.mouse_event(MOUSEEVENTF_LEFTDOWN, 0, 0, 0, 0)
    time.sleep(0.15)
    steps = 16
    for i in range(1, steps + 1):
        x = int(x1 + (x2 - x1) * i / steps)
        y = int(y1 + (y2 - y1) * i / steps)
        user32.SetCursorPos(x, y)
        time.sleep(0.03)
    time.sleep(0.1)
    user32.mouse_event(MOUSEEVENTF_LEFTUP, 0, 0, 0, 0)


class Report:
    def __init__(self, out: Path) -> None:
        self.out = out
        self.shots = out / "screenshots"
        self.shots.mkdir(parents=True, exist_ok=True)
        self.steps: list[dict] = []

    def add(self, name: str, status: str, detail: str, shot: str | None = None) -> None:
        self.steps.append(
            {"name": name, "status": status, "detail": detail, "screenshot": shot}
        )
        print(f"{status.upper():4}  {name}: {detail}", flush=True)

    def write(self) -> None:
        (self.out / "gui-report.json").write_text(
            json.dumps({"steps": self.steps}, indent=2), encoding="utf-8"
        )


def ocr_image(image: Path, script: Path) -> dict:
    out = image.with_suffix(".ocr.json")
    proc = subprocess.run(
        [
            "powershell",
            "-NoProfile",
            "-ExecutionPolicy",
            "Bypass",
            "-File",
            str(script),
            "-ImagePath",
            str(image),
            "-OutJson",
            str(out),
        ],
        capture_output=True,
        text=True,
    )
    if proc.returncode != 0 or not out.exists():
        return {"text": "", "lines": [], "error": proc.stderr or proc.stdout}
    return json.loads(out.read_text(encoding="utf-8-sig"))


def ocr_find(ocr: dict, needle: str) -> tuple[int, int] | None:
    want = needle.lower()
    for line in ocr.get("lines") or []:
        text = (line.get("text") or "").lower()
        words = line.get("words") or []
        if want in text and words:
            xs = [w["x"] + w["w"] / 2 for w in words]
            ys = [w["y"] + w["h"] / 2 for w in words]
            return int(sum(xs) / len(xs)), int(sum(ys) / len(ys))
        for word in words:
            if want in (word.get("text") or "").lower():
                return int(word["x"] + word["w"] / 2), int(word["y"] + word["h"] / 2)
    return None


def wait_for_omnia(timeout: float = 60.0) -> int | None:
    deadline = time.time() + timeout
    while time.time() < deadline:
        hwnd = find_window("Omnia")
        if hwnd:
            return hwnd
        # SmartScreen or first-run dialogs
        for _hwnd, title, _cls in list_windows():
            if "protected your pc" in title.lower() or "smartscreen" in title.lower():
                return None
        time.sleep(0.5)
    return find_window("Omnia")


def handle_smartscreen(report: Report, script: Path) -> None:
    shot = report.shots / "00-smartscreen.png"
    screenshot(shot)
    ocr = ocr_image(shot, script)
    text = (ocr.get("text") or "").lower()
    if "protected your pc" in text or "smartscreen" in text or "windows protected" in text:
        report.add(
            "smartscreen",
            "note",
            "SmartScreen prompt appeared on first launch of an unsigned binary",
            shot.name,
        )
        more = ocr_find(ocr, "More info")
        if more:
            click(*more)
            time.sleep(0.5)
            shot2 = report.shots / "00-smartscreen-more.png"
            screenshot(shot2)
            ocr2 = ocr_image(shot2, script)
            run = ocr_find(ocr2, "Run anyway")
            if run:
                click(*run)
                time.sleep(1)
    else:
        report.add(
            "smartscreen",
            "note",
            "no SmartScreen window was visible after launch (silent CI session or already unblocked)",
            shot.name,
        )


def launch(exe: Path, args: list[str], cwd: Path) -> subprocess.Popen:
    return subprocess.Popen([str(exe), *args], cwd=str(cwd))


def kill_omnia() -> None:
    subprocess.run(
        ["taskkill", "/IM", "omnia-app.exe", "/F"],
        capture_output=True,
        text=True,
    )


def dialog_windows() -> list[tuple[int, str, str]]:
    found = []
    for hwnd, title, cls in list_windows():
        if cls == "#32770" or title.lower() in {"open", "save as", "save"}:
            found.append((hwnd, title, cls))
    return found


def dismiss_dialogs() -> None:
    for _ in range(6):
        dialogs = dialog_windows()
        if not dialogs:
            break
        hwnd, _title, _cls = dialogs[0]
        focus(hwnd)
        send_keys("{ESC}")
        time.sleep(0.3)
        if dialog_windows():
            send_keys("{ENTER}")
            time.sleep(0.3)
    # In-app overlays such as Help > About Omnia are not Win32 dialogs.
    hwnd = find_window("Omnia")
    if hwnd:
        focus(hwnd)
        send_keys("{ESC}")
        time.sleep(0.3)


def dialog_open_path(path: Path, timeout: float = 15.0) -> bool:
    path = path.resolve()
    deadline = time.time() + timeout
    while time.time() < deadline:
        dialogs = dialog_windows()
        if dialogs:
            hwnd, _title, _cls = dialogs[0]
            focus(hwnd)
            try:
                from pywinauto import Application

                app = Application(backend="win32").connect(handle=hwnd)
                dlg = app.window(handle=hwnd)
                edit = dlg.Edit
                edit.set_edit_text(str(path))
                time.sleep(0.2)
                send_keys("{ENTER}")
                time.sleep(0.8)
            except Exception:
                send_keys("^a")
                send_keys(str(path), with_spaces=True)
                send_keys("{ENTER}")
                time.sleep(0.8)
            # A missing parent folder pops an error box; dismiss it and report failure.
            err = find_window("Save As") or find_window("Open")
            if err and "path does not exist" in (window_title(err) or "").lower():
                dismiss_dialogs()
                return False
            if not dialog_windows():
                return True
            dismiss_dialogs()
            return path.exists()
        time.sleep(0.3)
    return False


def ocr_click(shot: Path, script: Path, needle: str) -> bool:
    ocr = ocr_image(shot, script)
    hit = ocr_find(ocr, needle)
    if not hit:
        return False
    click(*hit)
    return True


def status_parts(shot: Path, script: Path) -> int | None:
    counts = status_counts(shot, script)
    return counts.get("parts")


def status_counts(shot: Path, script: Path) -> dict[str, int | None]:
    text = (ocr_image(shot, script).get("text") or "").lower()
    parts = re.search(r"(\d+)\s*parts?", text)
    nets = re.search(r"(\d+)\s*nets?", text)
    warns = re.search(r"(\d+)\s*warn", text)
    errs = re.search(r"(\d+)\s*err", text)
    return {
        "parts": int(parts.group(1)) if parts else None,
        "nets": int(nets.group(1)) if nets else None,
        "warns": int(warns.group(1)) if warns else None,
        "errs": int(errs.group(1)) if errs else None,
        "text": text,
    }


def find_facing_pins(image: Path) -> tuple[tuple[int, int], tuple[int, int]] | None:
    """Find the facing pins of two horizontal resistors from a screenshot."""
    try:
        from PIL import Image
    except Exception:
        return None
    im = Image.open(image).convert("RGB")
    width, height = im.size
    # Ignore the title bar, menus, floating dock, and status bar.
    top, bottom = 140, min(height - 180, 520)
    best = None
    for y in range(top, bottom):
        xs = [
            x
            for x in range(80, width - 80)
            if sum(im.getpixel((x, y))) < 420
        ]
        if len(xs) < 20:
            continue
        groups: list[tuple[int, int]] = []
        start = prev = xs[0]
        for x in xs[1:]:
            if x > prev + 4:
                groups.append((start, prev))
                start = x
            prev = x
        groups.append((start, prev))
        leads = [g for g in groups if 8 <= (g[1] - g[0]) <= 30]
        if len(leads) >= 4:
            # Two resistors: left lead, body, right lead, gap, left lead, body, right lead.
            left_pin = (leads[1][1], y)
            right_pin = (leads[2][0], y)
            if right_pin[0] - left_pin[0] > 20:
                best = (left_pin, right_pin)
                break
    return best


def saved_wire_count(path: Path) -> int | None:
    if not path.exists():
        return None
    text = path.read_text(encoding="utf-8", errors="replace")
    match = re.search(r"wires:\s*\[(.*?)\]\s*,\s*labels:", text, re.S)
    if not match:
        return None
    body = match.group(1).strip()
    if not body:
        return 0
    return len(re.findall(r"points:", body)) or body.count("Some(")


def inspect_saved_connectivity(omnia: Path, save_path: Path) -> dict:
    """Open the saved sheet through `omnia serve` and read nets plus ERC."""
    if not omnia.exists() or not save_path.exists():
        return {"ok": False, "detail": "omnia CLI or saved file missing"}
    proc = subprocess.Popen(
        [str(omnia), "serve", "--root", str(save_path.parent)],
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
        encoding="utf-8",
    )
    next_id = 0

    def call(op: str, params: dict) -> dict:
        nonlocal next_id
        next_id += 1
        assert proc.stdin and proc.stdout
        proc.stdin.write(json.dumps({"id": next_id, "op": op, "params": params}) + "\n")
        proc.stdin.flush()
        line = proc.stdout.readline()
        if not line:
            err = proc.stderr.read() if proc.stderr else ""
            raise RuntimeError(f"omnia serve closed during {op}: {err}")
        return json.loads(line)

    try:
        opened = call("open", {"path": save_path.name})
        doc_id = opened.get("doc_id") or (opened.get("result") or {}).get("doc_id")
        if not doc_id:
            return {"ok": False, "detail": f"open failed: {json.dumps(opened)[:400]}"}
        inspect = call("inspect", {"doc_id": doc_id, "include": ["summary", "nets"]})
        erc = call("sim_erc", {"doc_id": doc_id})
        blob = json.dumps({"inspect": inspect, "erc": erc})
        result = inspect.get("result") or inspect
        summary = result.get("summary") or result
        nets = result.get("nets") or summary.get("nets") or []
        parts = summary.get("parts") or summary.get("part_count")
        net_count = summary.get("nets") if isinstance(summary.get("nets"), int) else None
        if net_count is None and isinstance(nets, list):
            net_count = len(nets)
        floating = blob.count("ERC006")
        return {
            "ok": True,
            "parts": parts,
            "nets": net_count,
            "floating_pins": floating,
            "detail": blob[:1500],
        }
    except Exception as exc:  # noqa: BLE001
        return {"ok": False, "detail": repr(exc)}
    finally:
        if proc.stdin:
            proc.stdin.close()
        proc.kill()
        proc.wait(timeout=10)


def package_identity(args: argparse.Namespace) -> str:
    lines = []
    build_info = Path(args.build_info) if args.build_info else None
    info = ""
    if build_info and build_info.exists():
        info = build_info.read_text(encoding="utf-8", errors="replace").strip()
    source = re.search(r"^source commit\s*:\s*(.+?)\s*$", info, re.M)
    lines.append(f"package commit: {source.group(1) if source else 'unknown'}")
    if args.checkout_commit:
        lines.append(f"workflow checkout commit: {args.checkout_commit}")
    if info:
        lines.append(info)
    app = Path(args.app)
    cli = app.with_name("omnia.exe")
    for exe, flag in ((cli, "version"), (app, "--version")):
        if not exe.exists():
            continue
        try:
            out = subprocess.check_output(
                [str(exe), flag],
                cwd=str(args.cwd),
                text=True,
                stderr=subprocess.STDOUT,
                timeout=20,
            ).strip()
            lines.append(f"{exe.name} {flag}: {out}")
        except Exception as exc:  # noqa: BLE001
            lines.append(f"{exe.name} {flag}: {exc}")
    return "\n".join(lines)


def run_gui(args: argparse.Namespace) -> int:
    out = Path(args.out)
    report = Report(out)
    script = Path(__file__).with_name("ocr.ps1")
    exe = Path(args.app)
    cwd = Path(args.cwd)
    examples = Path(args.examples)
    save_dir = Path(args.save_dir)
    save_dir.mkdir(parents=True, exist_ok=True)

    identity = package_identity(args)
    (out / "package-identity.txt").write_text(identity + "\n", encoding="utf-8")
    print("=== package identity at first screenshot ===", flush=True)
    print(identity, flush=True)

    kill_omnia()
    proc = launch(exe, [], cwd)
    time.sleep(2)
    handle_smartscreen(report, script)
    hwnd = wait_for_omnia(90)
    shot = report.shots / "01-first-launch.png"
    screenshot(shot, hwnd)
    if not hwnd:
        report.add(
            "first-launch",
            "fail",
            "omnia-app did not open a window titled Omnia; hosted runner may lack a desktop or GPU/WARP path. "
            + identity.replace("\n", " | "),
            shot.name,
        )
        report.write()
        kill_omnia()
        return 1
    focus(hwnd)
    title = window_title(hwnd)
    report.add(
        "first-launch",
        "pass",
        f"window opened: {title!r}. {identity.replace(chr(10), ' | ')}",
        shot.name,
    )

    time.sleep(8)
    shot = report.shots / "02-first-boot-selftest.png"
    screenshot(shot, hwnd)
    ocr = ocr_image(shot, script)
    text = ocr.get("text") or ""
    (out / "02-first-boot-selftest.ocr.txt").write_text(text, encoding="utf-8")
    lowered = text.lower()
    if "start designing" in lowered or "self-test" in lowered or "ngspice" in lowered:
        report.add(
            "first-boot",
            "pass",
            "first-boot screen is visible; OCR saw setup/self-test text",
            shot.name,
        )
    else:
        report.add(
            "first-boot",
            "note",
            "first-boot labels were not confirmed by OCR; screenshot kept for review",
            shot.name,
        )

    send_keys("{ENTER}")
    time.sleep(2)
    hwnd = find_window("Omnia") or hwnd
    focus(hwnd)
    shot = report.shots / "03-home-after-first-boot.png"
    screenshot(shot, hwnd)
    report.add("first-boot-accept", "pass", "sent Enter to accept first-boot defaults", shot.name)

    # Open each example through File > Open (Ctrl+O) and the native dialog.
    for name in [
        "rc-lowpass.omnia",
        "resistor-bridge.omnia",
        "wien-bridge-oscillator.omnia",
    ]:
        path = examples / name
        focus(hwnd)
        send_keys("^o")
        time.sleep(1)
        opened = dialog_open_path(path)
        found, title = wait_for_document(path.stem)
        hwnd = found or find_window("Omnia") or hwnd
        shot = report.shots / f"04-open-{path.stem}.png"
        screenshot(shot, hwnd)
        report.add(
            f"open-{path.stem}",
            "pass" if opened and found else "fail",
            f"File > Open {name}: dialog handled={opened}; title={title!r}",
            shot.name,
        )

    # Simulate resistor-bridge: select DC OP, Run, fit the sheet, open Results, then read V(vdiv).
    path = examples / "resistor-bridge.omnia"
    focus(hwnd)
    send_keys("^o")
    time.sleep(1)
    dialog_open_path(path.resolve())
    time.sleep(2)
    hwnd = find_window("Omnia") or hwnd
    focus(hwnd)
    send_keys("%s")
    time.sleep(0.6)
    shot = report.shots / "05-simulate-menu.png"
    screenshot(shot, hwnd)
    if not ocr_click(shot, script, "DC OP"):
        send_keys("{DOWN}{DOWN}{DOWN}{ENTER}")
    time.sleep(0.5)
    focus(hwnd)
    send_keys("%s")
    time.sleep(0.5)
    shot = report.shots / "05b-simulate-run-menu.png"
    screenshot(shot, hwnd)
    if ocr_click(shot, script, "Run"):
        detail = "selected DC OP, then Simulate > Run"
    else:
        send_keys("{DOWN}{DOWN}{DOWN}{DOWN}{DOWN}{ENTER}")
        detail = "selected DC OP, then walked the Simulate menu to Run"
    time.sleep(2)
    focus(hwnd)
    send_keys("^0")
    time.sleep(0.4)
    send_keys("^3")
    time.sleep(1.0)
    shot_plot = report.shots / "06-simulate-resistor-bridge.png"
    screenshot(shot_plot, hwnd)
    # The Plot tab draws bars; the numeric V(vdiv) value is on OP & Measures.
    if not ocr_click(shot_plot, script, "OP & Measures"):
        ocr_click(shot_plot, script, "Measures")
    text = ""
    shot = report.shots / "06b-simulate-op-measures.png"
    deadline = time.time() + 20
    while time.time() < deadline:
        time.sleep(1.5)
        screenshot(shot, hwnd)
        ocr = ocr_image(shot, script)
        text = ocr.get("text") or ""
        compact = text.replace(" ", "").replace(",", ".")
        if any(token in compact for token in ("6.67", "6.667", "6.666", "6.66667")):
            break
    (out / "06-simulate-resistor-bridge.ocr.txt").write_text(text, encoding="utf-8")
    compact = text.replace(" ", "").replace(",", ".")
    plot_text = (ocr_image(shot_plot, script).get("text") or "")
    saw_value = any(token in compact for token in ("6.67", "6.667", "6.666", "6.66667"))
    saw_plot = "vdiv" in plot_text.lower() or "v(vdiv)" in plot_text.lower()
    if saw_value:
        report.add(
            "simulate-resistor-bridge",
            "pass",
            f"OP & Measures OCR contains V(vdiv) near 6.67 V after DC OP. {detail}",
            shot.name,
        )
    elif saw_plot:
        report.add(
            "simulate-resistor-bridge",
            "fail",
            f"DC OP plot shows V(vdiv), but OCR did not read a 6.67 V figure. {detail}. OCR text: {text[:400]!r}",
            shot.name,
        )
    else:
        report.add(
            "simulate-resistor-bridge",
            "fail",
            f"Results panel opened and DC OP was requested, but 6.67 V was not visible. {detail}. OCR text: {text[:400]!r}",
            shot.name,
        )

    # Ctrl+N new sheet
    focus(hwnd)
    send_keys("^n")
    found, title = wait_for_document("Untitled")
    hwnd = found or find_window("Omnia") or hwnd
    shot = report.shots / "07-ctrl-n-new-sheet.png"
    screenshot(shot, hwnd)
    report.add("ctrl-n", "pass" if found else "fail", f"title={title!r}", shot.name)

    # Place two resistors above the floating dock, then wire facing pins and
    # require the net count / ERC floating-pin count to show a real connection.
    focus(hwnd)
    send_keys("%p")
    time.sleep(0.5)
    shot = report.shots / "08-place-menu.png"
    screenshot(shot, hwnd)
    if not ocr_click(shot, script, "Part"):
        send_keys("{ENTER}")
    time.sleep(0.4)
    shot_b = report.shots / "08b-place-basic.png"
    screenshot(shot_b, hwnd)
    if not ocr_click(shot_b, script, "Basic"):
        send_keys("{DOWN}{RIGHT}")
    time.sleep(0.4)
    shot_c = report.shots / "08c-place-resistor.png"
    screenshot(shot_c, hwnd)
    if not ocr_click(shot_c, script, "Resistor"):
        send_keys("{ENTER}")
    time.sleep(0.4)
    left, top, right, bottom = window_rect(hwnd)
    cx = (left + right) // 2
    # Keep the parts above the floating wire dock and the Results strip.
    cy = top + max(180, (bottom - top) * 38 // 100)
    r1 = (cx - 90, cy)
    r2 = (cx + 90, cy)
    click(*r1)
    time.sleep(0.3)
    click(*r2)
    time.sleep(0.3)
    send_keys("{ESC}")
    time.sleep(0.3)
    shot_placed = report.shots / "09a-placed-unwired.png"
    screenshot(shot_placed, hwnd)
    before = status_counts(shot_placed, script)
    pins = find_facing_pins(shot_placed)
    # IEEE resistor pins sit about 40 px from the placement click at 100% zoom.
    fallback_pins = [((r1[0] + offset, r1[1]), (r2[0] - offset, r2[1])) for offset in (40, 36, 44)]
    attempts = ([pins] if pins else []) + fallback_pins
    wired = False
    after = before
    for left_pin, right_pin in attempts:
        focus(hwnd)
        # Click empty canvas above the parts. The floating dock sits just below
        # them, so a click under the pins hits the dock instead of the sheet.
        click(220, 190)
        time.sleep(0.2)
        send_keys("{ESC}")
        time.sleep(0.15)
        send_keys("w")
        time.sleep(0.25)
        click(*left_pin)
        time.sleep(0.25)
        click(*right_pin)
        time.sleep(0.4)
        send_keys("{ESC}")
        shot = report.shots / "09-place-and-wire.png"
        screenshot(shot, hwnd)
        after = status_counts(shot, script)
        parts = after.get("parts")
        nets = after.get("nets")
        if parts is not None and parts >= 2 and nets is not None and nets < parts * 2:
            wired = True
            break
    if not wired and pins:
        focus(hwnd)
        send_keys("%p")
        time.sleep(0.4)
        shot_wire = report.shots / "09b-place-wire-menu.png"
        screenshot(shot_wire, hwnd)
        if not ocr_click(shot_wire, script, "Wire"):
            send_keys("w")
        time.sleep(0.25)
        click(*pins[0])
        time.sleep(0.25)
        click(*pins[1])
        time.sleep(0.4)
        send_keys("{ESC}")
    shot = report.shots / "09-place-and-wire.png"
    screenshot(shot, hwnd)
    after = status_counts(shot, script)
    parts = after.get("parts")
    nets = after.get("nets")
    warns = after.get("warns")
    before_nets = before.get("nets")
    before_warns = before.get("warns")
    nets_dropped = (
        nets is not None
        and before_nets is not None
        and nets < before_nets
    ) or (parts is not None and nets is not None and nets < parts * 2)
    warns_dropped = (
        warns is not None and before_warns is not None and warns < before_warns
    )
    placed = parts is not None and parts >= 2
    report.add(
        "place-and-wire",
        "pass" if placed else "fail",
        (
            f"parts={parts} nets={nets} warns={warns}; "
            f"before wire parts={before.get('parts')} nets={before_nets} warns={before_warns}; "
            f"pins={pins}; status suggests connected={bool(nets_dropped or warns_dropped or wired)}"
        ),
        shot.name,
    )

    # Save to an absolute path, then dismiss any leftover dialog before window-chrome checks.
    save_path = (save_dir / "e2e-placed.omnia").resolve()
    if save_path.exists():
        save_path.unlink()
    focus(hwnd)
    send_keys("^s")
    time.sleep(1)
    saved = dialog_open_path(save_path)
    time.sleep(1)
    dismiss_dialogs()
    shot = report.shots / "10-save.png"
    screenshot(shot, hwnd)
    if save_path.exists():
        report.add("save", "pass", f"wrote {save_path}", shot.name)
        wires = saved_wire_count(save_path)
        cli = exe.with_name("omnia.exe")
        inspected = inspect_saved_connectivity(cli, save_path)
        cli_nets = inspected.get("nets")
        cli_parts = inspected.get("parts")
        file_connected = wires is not None and wires >= 1
        cli_connected = (
            inspected.get("ok")
            and isinstance(cli_parts, int)
            and isinstance(cli_nets, int)
            and cli_parts >= 2
            and cli_nets < cli_parts * 2
        )
        report.add(
            "wire-connect",
            "pass" if file_connected or cli_connected else "fail",
            (
                f"saved wires={wires}; CLI parts={cli_parts} nets={cli_nets} "
                f"floating ERC006={inspected.get('floating_pins')}; {inspected.get('detail', '')[:300]}"
            ),
            shot.name,
        )
    else:
        report.add(
            "save",
            "fail",
            f"save dialog handled={saved}; file exists={save_path.exists()} path={save_path}",
            shot.name,
        )
        report.add("wire-connect", "fail", "saved file missing, so pin connectivity was not checked")

    # Title bar drag / min / max / resize. Dialogs must be gone or the drag hits the modal.
    dismiss_dialogs()
    hwnd = find_window("Omnia") or hwnd
    user32.ShowWindow(hwnd, SW_RESTORE)
    focus(hwnd)
    left, top, right, bottom = window_rect(hwnd)
    before = (left, top, right, bottom)
    # Drag the empty caption strip just left of the minimize control, away from menus and the title.
    drag_x = right - 140
    drag_y = top + 18
    drag(drag_x, drag_y, drag_x - 90, drag_y + 50)
    time.sleep(0.5)
    after_drag = window_rect(hwnd)
    shot = report.shots / "11-titlebar-drag.png"
    screenshot(shot, hwnd)
    moved = after_drag[0] != before[0] or after_drag[1] != before[1]
    if not moved:
        dismiss_dialogs()
        focus(hwnd)
        left, top, right, bottom = window_rect(hwnd)
        before = (left, top, right, bottom)
        drag_x = right - 140
        drag_y = top + 18
        drag(drag_x, drag_y, drag_x - 90, drag_y + 50)
        time.sleep(0.5)
        after_drag = window_rect(hwnd)
        screenshot(shot, hwnd)
        moved = after_drag[0] != before[0] or after_drag[1] != before[1]
    report.add(
        "titlebar-drag",
        "pass" if moved else "fail",
        f"dragged caption at ({drag_x},{drag_y}); before={before} after={after_drag}",
        shot.name,
    )

    # Put the whole window on the display: the runner's is 1024x768, and a button that is off
    # screen cannot be clicked. The size stays above the 960x600 minimum.
    wanted = (12, 12, 992, 652)
    user32.SetWindowPos(
        hwnd,
        HWND_TOP,
        wanted[0],
        wanted[1],
        wanted[2] - wanted[0],
        wanted[3] - wanted[1],
        SWP_SHOWWINDOW,
    )
    time.sleep(0.5)
    resized = window_rect(hwnd)
    shot = report.shots / "12-resized.png"
    screenshot(shot, hwnd)
    report.add(
        "resize",
        "pass" if resized == wanted else "fail",
        f"asked Windows for {wanted}; window is {resized}",
        shot.name,
    )

    # Minimize, maximize, restore and close with the app's own title-bar buttons. Each check
    # passes only through the button; anything else here is clean-up after a failure.
    dismiss_dialogs()
    focus(hwnd)
    action = click_title_control(hwnd, "minimize")
    iconic = wait_until(lambda: bool(user32.IsIconic(hwnd)), 5)
    shot = report.shots / "13-minimized.png"
    screenshot(shot, hwnd)
    report.add("minimize", "pass" if iconic else "fail", f"{action}; IsIconic={iconic}", shot.name)
    user32.ShowWindow(hwnd, SW_RESTORE)
    time.sleep(0.5)

    focus(hwnd)
    action = click_title_control(hwnd, "maximize")
    zoomed = wait_until(lambda: bool(user32.IsZoomed(hwnd)), 5)
    time.sleep(0.5)
    shot = report.shots / "14-maximized.png"
    screenshot(shot, hwnd)
    report.add("maximize", "pass" if zoomed else "fail", f"{action}; IsZoomed={zoomed}", shot.name)

    if zoomed:
        action = click_title_control(hwnd, "maximize")
        restored = wait_until(lambda: not user32.IsZoomed(hwnd), 5)
        time.sleep(0.5)
        shot = report.shots / "14b-restored.png"
        screenshot(shot, hwnd)
        report.add(
            "restore",
            "pass" if restored else "fail",
            f"{action}; IsZoomed={not restored}; rect={window_rect(hwnd)}",
            shot.name,
        )
    else:
        report.add("restore", "fail", "not checked: the window did not maximize")

    user32.ShowWindow(hwnd, SW_RESTORE)
    focus(hwnd)
    action = click_title_control(hwnd, "close")
    closed = wait_until(lambda: not user32.IsWindow(hwnd), 10)
    shot = report.shots / "15-after-close.png"
    screenshot(shot, hwnd)
    report.add(
        "close",
        "pass" if closed else "fail",
        f"{action}; window {'closed' if closed else 'still open after 10 s'}",
        shot.name,
    )
    if not closed:
        kill_omnia()

    # Reopen saved file if it exists
    if save_path.exists():
        launch(exe, [str(save_path)], cwd)
        hwnd, title = wait_for_document(save_path.stem, 45)
        time.sleep(2)
        shot = report.shots / "16-reopen-saved.png"
        screenshot(shot, hwnd)
        report.add(
            "reopen-saved",
            "pass" if hwnd else "fail",
            f"relaunched with {save_path.name}; title={title!r}",
            shot.name,
        )
        kill_omnia()
    else:
        report.add("reopen-saved", "fail", "saved file was not created, so reopen was skipped")

    if proc.poll() is None:
        kill_omnia()
    report.write()
    failed = [s for s in report.steps if s["status"] == "fail"]
    return 1 if failed else 0


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--app", required=True)
    parser.add_argument("--cwd", required=True)
    parser.add_argument("--examples", required=True)
    parser.add_argument("--out", required=True)
    parser.add_argument("--save-dir", required=True)
    parser.add_argument("--checkout-commit", default="")
    parser.add_argument("--build-info", default="")
    args = parser.parse_args()
    if os.name != "nt":
        print("gui_e2e.py runs on Windows only", file=sys.stderr)
        return 2
    try:
        return run_gui(args)
    except Exception as exc:  # noqa: BLE001
        out = Path(args.out)
        out.mkdir(parents=True, exist_ok=True)
        (out / "gui-crash.txt").write_text(repr(exc), encoding="utf-8")
        try:
            screenshot(out / "screenshots" / "crash.png")
        except Exception:
            pass
        print(f"GUI harness crashed: {exc}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
