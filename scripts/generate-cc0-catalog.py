#!/usr/bin/env python3
"""Generate Omnia's expanded CC0 built-in component catalog (500+ parts across 25 families).

Every generated part is licensed CC0-1.0, uses only built-in Omnia/MIT symbols and original
CC0 SPICE models under `library/models/` (or `sim.kind = "none"` for schematic-only parts),
and carries an explicit simulation classification tag:
  - "verified-model"   : ideal primitive or validated model
  - "behavioural-model": original behavioural macromodel reproducing core function
  - "approximate-model": generic electrical approximation with documented limits
  - "schematic-only"   : symbol and pinout without simulation model

Re-run with `--write` to regenerate, or without flags to verify generated files are up to date.
"""
from __future__ import annotations

import argparse
import json
import re
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
PARTS_DIR = ROOT / "library" / "parts"

# Symbol pin tables matching `crates/omnia-symbols/pins.toml` exactly.
SYM_PINS: dict[str, list[tuple[str, str, str]]] = {
    "Diode-COM-Standard": [("1", "a", "passive"), ("2", "k", "passive")],
    "Diode-COM-Shottky": [("1", "a", "passive"), ("2", "k", "passive")],
    "Diode-COM-Zener": [("1", "a", "passive"), ("2", "k", "passive")],
    "Diode-COM-LED": [("1", "a", "passive"), ("2", "k", "passive")],
    "Diode-COM-Photodiode": [("1", "a", "passive"), ("2", "k", "passive")],
    "Diode-COM-Varicap": [("1", "a", "passive"), ("2", "k", "passive")],
    "Capacitor-IEEE-NonPolarized": [("1", "a", "passive"), ("2", "b", "passive")],
    "Capacitor-IEC-NonPolarized": [("1", "a", "passive"), ("2", "b", "passive")],
    "Capacitor-IEEE-Polarized": [("1", "pos", "passive"), ("2", "neg", "passive")],
    "Inductor-COM-Air": [("1", "a", "passive"), ("2", "b", "passive")],
    "Inductor-COM-Ferrite-Bead": [("1", "a", "passive"), ("2", "b", "passive")],
    "Fuse-IEC": [("1", "a", "passive"), ("2", "b", "passive")],
    "Miscellaneous-COM-Crystal_Oscillator": [("1", "a", "passive"), ("2", "b", "passive")],
    "Resistor-IEEE-Thermistor": [("1", "a", "passive"), ("2", "b", "passive")],
    "Resistor-IEEE-Photoresistor": [("1", "a", "passive"), ("2", "b", "passive")],
    "Resistor-IEEE-Varistor": [("1", "a", "passive"), ("2", "b", "passive")],
    "Transistor-COM-BJT-NPN": [("1", "c", "passive"), ("2", "b", "input"), ("3", "e", "passive")],
    "Transistor-COM-BJT-PNP": [("1", "c", "passive"), ("2", "b", "input"), ("3", "e", "passive")],
    "Transistor-COM-Darlington-NPN": [("1", "c", "passive"), ("2", "b", "input"), ("3", "e", "passive")],
    "Transistor-COM-Darlington-PNP": [("1", "c", "passive"), ("2", "b", "input"), ("3", "e", "passive")],
    "Transistor-COM-Phototransitor": [("1", "c", "passive"), ("2", "b", "input"), ("3", "e", "passive")],
    "Transistor-COM-MOSFET-N-Enhancement": [("1", "d", "passive"), ("2", "g", "input"), ("3", "s", "passive")],
    "Transistor-COM-MOSFET-P-Enhancement": [("1", "d", "passive"), ("2", "g", "input"), ("3", "s", "passive")],
    "Transistor-Omnia-JFET-N": [("1", "d", "passive"), ("2", "g", "input"), ("3", "s", "passive")],
    "Transistor-Omnia-JFET-P": [("1", "d", "passive"), ("2", "g", "input"), ("3", "s", "passive")],
    "Thyristor-Omnia-SCR": [("1", "a", "passive"), ("2", "k", "passive"), ("3", "g", "input")],
    "Thyristor-Omnia-TRIAC": [("1", "mt1", "passive"), ("2", "mt2", "passive"), ("3", "g", "input")],
    "IC-COM-OpAmp": [
        ("3", "in+", "input"),
        ("2", "in-", "input"),
        ("1", "out", "output"),
        ("8", "v+", "power"),
        ("4", "v-", "power"),
    ],
    "IC-COM-Comparator": [("3", "in+", "input"), ("2", "in-", "input"), ("1", "out", "output")],
    "Regulator-Omnia-3Pin": [("1", "in", "power"), ("2", "gnd", "ground"), ("3", "out", "power")],
    "IC-Omnia-Switcher": [
        ("1", "vin", "power"),
        ("2", "gnd", "ground"),
        ("3", "out", "power"),
        ("4", "fb", "input"),
    ],
    "IC-Omnia-Timer555": [
        ("8", "vcc", "power"),
        ("4", "rst", "input"),
        ("6", "thr", "input"),
        ("2", "trig", "input"),
        ("7", "dis", "output"),
        ("3", "out", "output"),
        ("5", "ctrl", "input"),
        ("1", "gnd", "ground"),
    ],
    "IC-COM-Logic-AND": [("1", "a", "input"), ("2", "b", "input"), ("3", "y", "output")],
    "IC-COM-Logic-OR": [("1", "a", "input"), ("2", "b", "input"), ("3", "y", "output")],
    "IC-COM-Logic-NAND": [("1", "a", "input"), ("2", "b", "input"), ("3", "y", "output")],
    "IC-COM-Logic-NOR": [("1", "a", "input"), ("2", "b", "input"), ("3", "y", "output")],
    "IC-COM-Logic-XOR": [("1", "a", "input"), ("2", "b", "input"), ("3", "y", "output")],
    "IC-COM-Logic-XNOR": [("1", "a", "input"), ("2", "b", "input"), ("3", "y", "output")],
    "IC-COM-Logic-Inverter": [("1", "a", "input"), ("2", "y", "output")],
    "IC-COM-Logic-Buffer": [("1", "a", "input"), ("2", "y", "output")],
    "IC-COM-Schmitt-Inverted": [("1", "a", "input"), ("2", "y", "output")],
    "IC-COM-FlipFlop-ClockedD": [
        ("1", "d", "input"),
        ("2", "clk", "input"),
        ("3", "q", "output"),
        ("4", "qn", "output"),
    ],
    "Optocoupler-Omnia-NPN": [
        ("1", "anode", "passive"),
        ("2", "cathode", "passive"),
        ("3", "emitter", "passive"),
        ("4", "collector", "passive"),
    ],
    "Sensor-Omnia-3Pin": [("1", "vcc", "power"), ("2", "out", "output"), ("3", "gnd", "ground")],
    "Switch-COM-SPST": [("1", "a", "passive"), ("2", "b", "passive")],
    "Switch-COM-SPDT": [("1", "com", "passive"), ("2", "no", "passive"), ("3", "nc", "passive")],
    "Switch-COM-Pushbutton-NO": [("1", "a", "passive"), ("2", "b", "passive")],
    "Relay-IEEE-SPST-NO": [
        ("1", "coil+", "passive"),
        ("2", "coil-", "passive"),
        ("3", "com", "passive"),
        ("4", "no", "passive"),
    ],
    "Relay-IEEE-SPDT": [
        ("1", "coil+", "passive"),
        ("2", "coil-", "passive"),
        ("3", "com", "passive"),
        ("4", "nc", "passive"),
        ("5", "no", "passive"),
    ],
    "Transformer-COM-Standard": [
        ("1", "p1", "passive"),
        ("2", "p2", "passive"),
        ("3", "s1", "passive"),
        ("4", "s2", "passive"),
    ],
    "Transformer-COM-Center": [
        ("1", "p1", "passive"),
        ("2", "p2", "passive"),
        ("3", "s1", "passive"),
        ("4", "ct", "passive"),
        ("5", "s2", "passive"),
    ],
    "Source-COM-Battery-Single": [("1", "pos", "power"), ("2", "neg", "ground")],
    "Source-COM-Battery-Multiple": [("1", "pos", "power"), ("2", "neg", "ground")],
    "Source-COM-Photovoltaic": [("1", "pos", "power"), ("2", "neg", "ground")],
    "Audio-COM-Buzzer": [("1", "pos", "passive"), ("2", "neg", "passive")],
    "Audio-COM-Loudspeaker": [("1", "pos", "passive"), ("2", "neg", "passive")],
    "Audio-IEEE-Microphone": [("1", "pos", "passive"), ("2", "neg", "passive")],
    "Miscellaneous-COM-Lamp-Indicator": [("1", "a", "passive"), ("2", "b", "passive")],
    "IC-Omnia-Driver": [
        ("1", "in1", "input"),
        ("2", "in2", "input"),
        ("3", "vcc", "power"),
        ("4", "gnd", "ground"),
        ("5", "out1", "output"),
        ("6", "out2", "output"),
    ],
    "IC-Omnia-Digital": [
        ("1", "in1", "input"),
        ("2", "in2", "input"),
        ("3", "clk", "input"),
        ("4", "en", "input"),
        ("5", "vcc", "power"),
        ("6", "q0", "output"),
        ("7", "q1", "output"),
        ("8", "gnd", "ground"),
    ],
    "IC-Omnia-MCU": [
        ("1", "vcc", "power"),
        ("2", "gnd", "ground"),
        ("3", "rst", "input"),
        ("4", "io0", "bidir"),
        ("5", "io1", "bidir"),
        ("6", "io2", "bidir"),
        ("7", "tx", "output"),
        ("8", "rx", "input"),
    ],
    "Display-Omnia-Module": [
        ("1", "vcc", "power"),
        ("2", "gnd", "ground"),
        ("3", "sda", "bidir"),
        ("4", "scl", "input"),
    ],
    "Connector-Omnia-2Pin": [("1", "p1", "passive"), ("2", "p2", "passive")],
    "Connector-Omnia-4Pin": [
        ("1", "p1", "passive"),
        ("2", "p2", "passive"),
        ("3", "p3", "passive"),
        ("4", "p4", "passive"),
    ],
}


def q(s: str) -> str:
    return json.dumps(s, ensure_ascii=False)


def slugify(raw: str) -> str:
    s = re.sub(r"[^a-z0-9._-]+", "-", raw.lower()).strip("-._")
    assert re.fullmatch(r"[a-z0-9][a-z0-9._-]{0,63}", s), f"Bad slug {s!r} from {raw!r}"
    return s


def render_part(
    *,
    folder: str,
    part_id: str,
    name: str,
    category: str,
    description: str,
    tags: list[str],
    prefix: str,
    symbol: str,
    default: bool = False,
    sim_kind: str = "none",
    spice_prefix: str | None = None,
    model_file: str | None = None,
    entry: str | None = None,
    sim_pins: list[str] | None = None,
    supply: tuple[list[str], list[str] | None] | None = None,
    pins_override: list[tuple[str, str, str]] | None = None,
) -> tuple[Path, str]:
    pid = slugify(part_id)
    pins = pins_override if pins_override is not None else SYM_PINS[symbol]
    # Validate tag caps (PK7: <= 64 tags, <= 32 bytes each)
    clean_tags: list[str] = []
    seen = set()
    for t in tags:
        t = t.strip()
        if not t or len(t.encode("utf-8")) > 32:
            t = t.encode("utf-8")[:32].decode("utf-8", errors="ignore").strip()
        if t and t.lower() not in seen:
            seen.add(t.lower())
            clean_tags.append(t)

    lines = [
        "# Generated by scripts/generate-cc0-catalog.py",
        "schema = 1",
        f"id = {q(pid)}",
        f"name = {q(name)}",
        f"category = {q(category)}",
        f"description = {q(description)}",
        f"tags = {json.dumps(clean_tags, ensure_ascii=False)}",
        f"designator_prefix = {q(prefix)}",
        "",
        "[symbol]",
        f"builtin = {q(symbol)}",
    ]
    if default:
        lines.append("default = true")
    lines.append("")

    for num, pname, role in pins:
        lines.extend([
            "[[pins]]",
            f"number = {q(num)}",
            f"name = {q(pname)}",
            f"role = {q(role)}",
            "",
        ])

    lines.append("[sim]")
    lines.append(f"kind = {q(sim_kind)}")
    if sim_kind == "model":
        assert spice_prefix and model_file and entry
        sp = sim_pins if sim_pins is not None else [p[0] for p in pins]
        lines.append(f"spice_prefix = {q(spice_prefix)}")
        lines.append(f"file = {q(model_file)}")
        lines.append(f"entry = {q(entry)}")
        lines.append(f"pins = {json.dumps(sp)}")
    elif sim_kind == "subckt":
        assert model_file and entry
        sp = sim_pins if sim_pins is not None else [p[0] for p in pins]
        lines.append(f"file = {q(model_file)}")
        lines.append(f"entry = {q(entry)}")
        lines.append(f"pins = {json.dumps(sp)}")
    if supply is not None:
        sp_pins, implicit = supply
        lines.append("")
        lines.append("[sim.supply]")
        lines.append(f"pins = {json.dumps(sp_pins)}")
        if implicit is not None:
            lines.append(f"implicit = {json.dumps(implicit)}")

    lines.append("")
    lines.append("[license]")
    lines.append('spdx = "CC0-1.0"')
    if model_file:
        lines.append(f"source = {q(model_file)}")
    lines.append("")

    path = PARTS_DIR / folder / f"cat-{pid}.toml"
    return path, "\n".join(lines)


def build_all() -> dict[Path, str]:
    out: dict[Path, str] = {}
    used_ids: set[str] = set()

    def add(**kw):
        path, text = render_part(**kw)
        pid = slugify(kw["part_id"])
        assert pid not in used_ids, f"Duplicate part id {pid}"
        used_ids.add(pid)
        out[path] = text

    # =========================================================================
    # 1. RECTIFIER DIODES (22 parts)
    # =========================================================================
    rectifiers = [
        ("1n4001g", "1N4001G", "50 V 1 A silicon rectifier diode (DO-41)", "OM_RECT_1A", ["1N4001", "rectifier", "1A", "50V"]),
        ("1n4004g", "1N4004G", "400 V 1 A silicon rectifier diode (DO-41)", "OM_RECT_1A", ["1N4004", "rectifier", "1A", "400V"]),
        ("1n4007g", "1N4007G", "1000 V 1 A silicon rectifier diode (DO-41)", "OM_RECT_1A", ["1N4007", "rectifier", "1A", "1000V"]),
        ("s1m", "S1M", "1000 V 1 A SMD silicon rectifier diode (SMA)", "OM_RECT_1A", ["S1M", "rectifier", "SMD", "SMA"]),
        ("1n5400", "1N5400", "50 V 3 A power silicon rectifier diode (DO-201AD)", "OM_RECT_3A", ["1N5400", "rectifier", "3A", "50V"]),
        ("1n5401", "1N5401", "100 V 3 A power silicon rectifier diode (DO-201AD)", "OM_RECT_3A", ["1N5401", "rectifier", "3A", "100V"]),
        ("1n5402", "1N5402", "200 V 3 A power silicon rectifier diode (DO-201AD)", "OM_RECT_3A", ["1N5402", "rectifier", "3A", "200V"]),
        ("1n5404", "1N5404", "400 V 3 A power silicon rectifier diode (DO-201AD)", "OM_RECT_3A", ["1N5404", "rectifier", "3A", "400V"]),
        ("1n5406", "1N5406", "600 V 3 A power silicon rectifier diode (DO-201AD)", "OM_RECT_3A", ["1N5406", "rectifier", "3A", "600V"]),
        ("1n5408", "1N5408", "1000 V 3 A power silicon rectifier diode (DO-201AD)", "OM_RECT_3A", ["1N5408", "rectifier", "3A", "1000V"]),
        ("s3m", "S3M", "1000 V 3 A SMD silicon rectifier diode (SMC)", "OM_RECT_3A", ["S3M", "rectifier", "3A", "SMD"]),
        ("p600j", "P600J", "600 V 6 A high-current silicon rectifier diode", "OM_RECT_6A", ["P600J", "rectifier", "6A"]),
        ("6a10", "6A10", "1000 V 6 A high-current silicon rectifier diode", "OM_RECT_6A", ["6A10", "rectifier", "6A", "1000V"]),
        ("fr104", "FR104", "400 V 1 A fast-recovery rectifier diode", "OM_RECT_FAST_1A", ["FR104", "fast-recovery", "rectifier"]),
        ("fr107", "FR107", "1000 V 1 A fast-recovery rectifier diode", "OM_RECT_FAST_1A", ["FR107", "fast-recovery", "rectifier"]),
        ("uf4001", "UF4001", "50 V 1 A ultrafast rectifier diode (trr 50 ns)", "OM_RECT_UFAST_1A", ["UF4001", "ultrafast", "rectifier"]),
        ("uf4004", "UF4004", "400 V 1 A ultrafast rectifier diode (trr 50 ns)", "OM_RECT_UFAST_1A", ["UF4004", "ultrafast", "rectifier"]),
        ("uf4007", "UF4007", "1000 V 1 A ultrafast rectifier diode (trr 75 ns)", "OM_RECT_UFAST_1A", ["UF4007", "ultrafast", "rectifier"]),
        ("her108", "HER108", "1000 V 1 A high-efficiency ultrafast rectifier", "OM_RECT_UFAST_1A", ["HER108", "ultrafast", "rectifier"]),
        ("mur120", "MUR120", "200 V 1 A ultrafast switching rectifier", "OM_RECT_UFAST_1A", ["MUR120", "ultrafast", "rectifier"]),
        ("uf5408", "UF5408", "1000 V 3 A ultrafast power rectifier", "OM_RECT_UFAST_3A", ["UF5408", "ultrafast", "3A"]),
        ("mur460", "MUR460", "600 V 4 A ultrafast power rectifier", "OM_RECT_UFAST_3A", ["MUR460", "ultrafast", "4A"]),
    ]
    for pid, name, desc, entry, tags in rectifiers:
        add(
            folder="diodes", part_id=pid, name=name, category="Diodes",
            description=f"{desc}. Generic SPICE approximation.",
            tags=["diode", "approximate-model", *tags], prefix="D",
            symbol="Diode-COM-Standard", sim_kind="model", spice_prefix="D",
            model_file="models/diodes/power-rectifiers.lib", entry=entry,
        )

    # =========================================================================
    # 2. SIGNAL & SCHOTTKY DIODES (24 parts)
    # =========================================================================
    sig_schottky = [
        ("1n914", "1N914", "100 V 200 mA fast switching signal diode (DO-35)", "Diode-COM-Standard", "OM_SIG_FAST", False, ["signal", "switching", "1N914"]),
        ("1n4448", "1N4448", "100 V 250 mA high-speed switching diode (DO-35)", "Diode-COM-Standard", "OM_SIG_FAST", False, ["signal", "switching", "1N4448"]),
        ("bas16", "BAS16", "75 V 200 mA SMD fast switching diode (SOT-23)", "Diode-COM-Standard", "OM_SIG_FAST", False, ["signal", "SMD", "SOT-23"]),
        ("bav99", "BAV99", "70 V fast switching signal diode element (SOT-23)", "Diode-COM-Standard", "OM_SIG_FAST", False, ["signal", "SMD", "BAV99"]),
        ("bav21", "BAV21", "250 V 200 mA high-voltage signal diode (DO-35)", "Diode-COM-Standard", "OM_SIG_HV", False, ["signal", "high-voltage", "BAV21"]),
        ("bas116", "BAS116", "75 V low-leakage signal diode (SOT-23)", "Diode-COM-Standard", "OM_SIG_LOWLEAK", False, ["signal", "low-leakage", "SMD"]),
        ("bav199", "BAV199", "70 V ultra-low-leakage diode element (SOT-23)", "Diode-COM-Standard", "OM_SIG_LOWLEAK", False, ["signal", "low-leakage", "SMD"]),
        ("1n5819", "1N5819", "40 V 1 A Schottky barrier rectifier (DO-41)", "Diode-COM-Shottky", "OM_SCHOTTKY_1A", True, ["schottky", "1A", "40V"]),
        ("1n5817", "1N5817", "20 V 1 A Schottky barrier rectifier (DO-41)", "Diode-COM-Shottky", "OM_SCHOTTKY_1A", False, ["schottky", "1A", "20V"]),
        ("1n5818", "1N5818", "30 V 1 A Schottky barrier rectifier (DO-41)", "Diode-COM-Shottky", "OM_SCHOTTKY_1A", False, ["schottky", "1A", "30V"]),
        ("1n5820", "1N5820", "20 V 3 A Schottky barrier rectifier (DO-201AD)", "Diode-COM-Shottky", "OM_SCHOTTKY_3A", False, ["schottky", "3A", "20V"]),
        ("1n5821", "1N5821", "30 V 3 A Schottky barrier rectifier (DO-201AD)", "Diode-COM-Shottky", "OM_SCHOTTKY_3A", False, ["schottky", "3A", "30V"]),
        ("1n5822", "1N5822", "40 V 3 A Schottky barrier rectifier (DO-201AD)", "Diode-COM-Shottky", "OM_SCHOTTKY_3A", False, ["schottky", "3A", "40V"]),
        ("bat54", "BAT54", "30 V 200 mA small-signal Schottky diode (SOT-23)", "Diode-COM-Shottky", "OM_SCHOTTKY_SIG", False, ["schottky", "small-signal", "SMD"]),
        ("bat42", "BAT42", "30 V 200 mA small-signal Schottky diode (DO-35)", "Diode-COM-Shottky", "OM_SCHOTTKY_SIG", False, ["schottky", "small-signal"]),
        ("bat43", "BAT43", "30 V 200 mA small-signal Schottky diode (DO-35)", "Diode-COM-Shottky", "OM_SCHOTTKY_SIG", False, ["schottky", "small-signal"]),
        ("bat85", "BAT85", "30 V 200 mA fast Schottky barrier diode (DO-35)", "Diode-COM-Shottky", "OM_SCHOTTKY_SIG", False, ["schottky", "small-signal"]),
        ("1n5711", "1N5711", "70 V RF small-signal Schottky diode (DO-35)", "Diode-COM-Shottky", "OM_SCHOTTKY_SIG", False, ["schottky", "RF"]),
        ("ss14", "SS14", "40 V 1 A SMD Schottky rectifier (SMA)", "Diode-COM-Shottky", "OM_SCHOTTKY_1A", False, ["schottky", "SMD", "1A"]),
        ("ss24", "SS24", "40 V 2 A SMD Schottky rectifier (SMB)", "Diode-COM-Shottky", "OM_SCHOTTKY_2A", False, ["schottky", "SMD", "2A"]),
        ("ss34", "SS34", "40 V 3 A SMD Schottky rectifier (SMC)", "Diode-COM-Shottky", "OM_SCHOTTKY_3A", False, ["schottky", "SMD", "3A"]),
        ("mbr140", "MBR140", "40 V 1 A Schottky power rectifier (SOD-123)", "Diode-COM-Shottky", "OM_SCHOTTKY_1A", False, ["schottky", "SMD", "1A"]),
        ("sb540", "SB540", "40 V 5 A Schottky power rectifier (DO-201AD)", "Diode-COM-Shottky", "OM_SCHOTTKY_5A", False, ["schottky", "5A", "40V"]),
        ("sb560", "SB560", "60 V 5 A Schottky power rectifier (DO-201AD)", "Diode-COM-Shottky", "OM_SCHOTTKY_5A", False, ["schottky", "5A", "60V"]),
    ]
    for pid, name, desc, sym, entry, is_def, tags in sig_schottky:
        add(
            folder="diodes", part_id=pid, name=name, category="Diodes",
            description=f"{desc}. Generic SPICE approximation.",
            tags=["diode", "approximate-model", *tags], prefix="D",
            symbol=sym, default=is_def, sim_kind="model", spice_prefix="D",
            model_file="models/diodes/schottky-signal.lib", entry=entry,
        )

    # =========================================================================
    # 3. ZENER & TVS DIODES (42 parts)
    # =========================================================================
    zeners = [
        ("2v4", "2.4 V", "OM_ZENER_2V4"), ("2v7", "2.7 V", "OM_ZENER_2V7"),
        ("3v0", "3.0 V", "OM_ZENER_3V0"), ("3v3", "3.3 V", "OM_ZENER_3V3"),
        ("3v6", "3.6 V", "OM_ZENER_3V6"), ("3v9", "3.9 V", "OM_ZENER_3V9"),
        ("4v3", "4.3 V", "OM_ZENER_4V3"), ("4v7", "4.7 V", "OM_ZENER_4V7"),
        ("5v1", "5.1 V", "OM_ZENER_5V1"), ("5v6", "5.6 V", "OM_ZENER_5V6"),
        ("6v2", "6.2 V", "OM_ZENER_6V2"), ("6v8", "6.8 V", "OM_ZENER_6V8"),
        ("7v5", "7.5 V", "OM_ZENER_7V5"), ("8v2", "8.2 V", "OM_ZENER_8V2"),
        ("9v1", "9.1 V", "OM_ZENER_9V1"), ("10v", "10 V", "OM_ZENER_10V"),
        ("11v", "11 V", "OM_ZENER_11V"), ("12v", "12 V", "OM_ZENER_12V"),
        ("13v", "13 V", "OM_ZENER_13V"), ("15v", "15 V", "OM_ZENER_15V"),
        ("16v", "16 V", "OM_ZENER_16V"), ("18v", "18 V", "OM_ZENER_18V"),
        ("20v", "20 V", "OM_ZENER_20V"), ("22v", "22 V", "OM_ZENER_22V"),
        ("24v", "24 V", "OM_ZENER_24V"), ("27v", "27 V", "OM_ZENER_27V"),
        ("30v", "30 V", "OM_ZENER_30V"), ("33v", "33 V", "OM_ZENER_33V"),
    ]
    for code, volts, entry in zeners:
        up = code.upper().rstrip("V") if code.endswith("v") and "v" in code[:-1] else code.upper()
        name = f"BZX55C{up}"
        add(
            folder="diodes", part_id=f"bzx55c{code}", name=name, category="Diodes",
            description=f"{volts} 500 mW Zener voltage regulator diode (DO-35). Generic SPICE model.",
            tags=["diode", "zener", "voltage-reference", "approximate-model", volts],
            prefix="D", symbol="Diode-COM-Zener", default=(code == "5v1"),
            sim_kind="model", spice_prefix="D",
            model_file="models/diodes/zener-tvs.lib", entry=entry,
        )
    # Popular 1 W 1N47xx Zeners
    for num, volts, entry in [
        ("1N4728A", "3.3 V", "OM_ZENER_3V3"),
        ("1N4732A", "4.7 V", "OM_ZENER_4V7"),
        ("1N4733A", "5.1 V", "OM_ZENER_5V1"),
        ("1N4735A", "6.2 V", "OM_ZENER_6V2"),
        ("1N4739A", "9.1 V", "OM_ZENER_9V1"),
        ("1N4742A", "12 V", "OM_ZENER_12V"),
        ("1N4744A", "15 V", "OM_ZENER_15V"),
        ("1N4749A", "24 V", "OM_ZENER_24V"),
    ]:
        add(
            folder="diodes", part_id=num.lower(), name=num, category="Diodes",
            description=f"{volts} 1 W Zener regulator diode (DO-41). Generic SPICE model.",
            tags=["diode", "zener", "1W", "approximate-model", volts],
            prefix="D", symbol="Diode-COM-Zener",
            sim_kind="model", spice_prefix="D",
            model_file="models/diodes/zener-tvs.lib", entry=entry,
        )
    # Unidirectional & Bidirectional TVS diodes
    for pid, name, desc, kind, entry, tags in [
        ("smbj5.0a", "SMBJ5.0A", "5.0 V 600 W unidirectional TVS protection diode", "model", "OM_TVS_UNI_5V", ["TVS", "ESD", "5V"]),
        ("smbj6.8a", "SMBJ6.8A", "6.8 V 600 W unidirectional TVS protection diode", "model", "OM_TVS_UNI_6V8", ["TVS", "ESD", "6.8V"]),
        ("smbj12a", "SMBJ12A", "12 V 600 W unidirectional TVS protection diode", "model", "OM_TVS_UNI_12V", ["TVS", "ESD", "12V"]),
        ("smbj15a", "SMBJ15A", "15 V 600 W unidirectional TVS protection diode", "model", "OM_TVS_UNI_15V", ["TVS", "ESD", "15V"]),
        ("smbj18a", "SMBJ18A", "18 V 600 W unidirectional TVS protection diode", "model", "OM_TVS_UNI_18V", ["TVS", "ESD", "18V"]),
        ("smbj24a", "SMBJ24A", "24 V 600 W unidirectional TVS protection diode", "model", "OM_TVS_UNI_24V", ["TVS", "ESD", "24V"]),
        ("smbj33a", "SMBJ33A", "33 V 600 W unidirectional TVS protection diode", "model", "OM_TVS_UNI_33V", ["TVS", "ESD", "33V"]),
        ("p6ke15a", "P6KE15A", "15 V 600 W axial unidirectional TVS diode", "model", "OM_TVS_UNI_15V", ["TVS", "surge", "15V"]),
        ("smbj5.0ca", "SMBJ5.0CA", "5.0 V 600 W bidirectional TVS protection diode", "subckt", "OM_TVS_BI_5V", ["TVS", "bidirectional", "5V"]),
        ("smbj12ca", "SMBJ12CA", "12 V 600 W bidirectional TVS protection diode", "subckt", "OM_TVS_BI_12V", ["TVS", "bidirectional", "12V"]),
        ("smbj24ca", "SMBJ24CA", "24 V 600 W bidirectional TVS protection diode", "subckt", "OM_TVS_BI_24V", ["TVS", "bidirectional", "24V"]),
    ]:
        add(
            folder="diodes", part_id=pid, name=name, category="Diodes",
            description=f"{desc}. Generic SPICE approximation.",
            tags=["diode", "protection", "approximate-model", *tags], prefix="D",
            symbol="Diode-COM-Zener", sim_kind=kind,
            spice_prefix="D" if kind == "model" else None,
            model_file="models/diodes/zener-tvs.lib", entry=entry,
        )

    # =========================================================================
    # 4. LEDs & VARICAPS (23 parts)
    # =========================================================================
    leds = [
        ("led-red-5mm", "LED Red 5mm", "Standard red 5 mm LED (625 nm, Vf ~1.85 V)", "OM_LED_RED", True, ["red", "5mm", "through-hole"]),
        ("led-green-5mm", "LED Green 5mm", "Standard yellow-green 5 mm LED (570 nm, Vf ~2.15 V)", "OM_LED_GREEN", False, ["green", "5mm"]),
        ("led-puregreen-5mm", "LED Emerald Green 5mm", "High-brightness pure green 5 mm LED (525 nm, Vf ~3.0 V)", "OM_LED_PUREGREEN", False, ["green", "525nm", "5mm"]),
        ("led-yellow-5mm", "LED Yellow 5mm", "Standard yellow 5 mm LED (590 nm, Vf ~2.05 V)", "OM_LED_YELLOW", False, ["yellow", "5mm"]),
        ("led-amber-5mm", "LED Amber 5mm", "Standard orange/amber 5 mm LED (605 nm, Vf ~2.0 V)", "OM_LED_ORANGE", False, ["amber", "orange", "5mm"]),
        ("led-blue-5mm", "LED Blue 5mm", "High-brightness blue 5 mm LED (470 nm, Vf ~3.1 V)", "OM_LED_BLUE", False, ["blue", "5mm"]),
        ("led-white-5mm", "LED Cool White 5mm", "Cool white 5 mm LED (6000 K, Vf ~3.15 V)", "OM_LED_WHITE", False, ["white", "5mm"]),
        ("led-warmwhite-5mm", "LED Warm White 5mm", "Warm white 5 mm LED (3000 K, Vf ~3.15 V)", "OM_LED_WHITE", False, ["warm-white", "5mm"]),
        ("led-uv-5mm", "LED UV 395nm", "Ultraviolet 5 mm LED (395 nm, Vf ~3.4 V)", "OM_LED_UV", False, ["uv", "395nm", "5mm"]),
        ("led-ir-850nm", "LED IR 850nm", "Infrared emitter LED (850 nm, Vf ~1.4 V)", "OM_LED_IR850", False, ["infrared", "IR", "850nm"]),
        ("led-ir-940nm", "LED IR 940nm", "Remote-control infrared LED (940 nm, Vf ~1.25 V)", "OM_LED_IR940", False, ["infrared", "IR", "940nm"]),
        ("led-0603-red", "LED Red 0603", "SMD 0603 red indicator LED (Vf ~1.85 V)", "OM_LED_RED", False, ["red", "SMD", "0603"]),
        ("led-0603-green", "LED Green 0603", "SMD 0603 green indicator LED (Vf ~2.15 V)", "OM_LED_GREEN", False, ["green", "SMD", "0603"]),
        ("led-0603-yellow", "LED Yellow 0603", "SMD 0603 yellow indicator LED (Vf ~2.05 V)", "OM_LED_YELLOW", False, ["yellow", "SMD", "0603"]),
        ("led-0603-blue", "LED Blue 0603", "SMD 0603 blue indicator LED (Vf ~3.1 V)", "OM_LED_BLUE", False, ["blue", "SMD", "0603"]),
        ("led-0603-white", "LED White 0603", "SMD 0603 white indicator LED (Vf ~3.15 V)", "OM_LED_WHITE", False, ["white", "SMD", "0603"]),
        ("led-0805-red", "LED Red 0805", "SMD 0805 red indicator LED (Vf ~1.85 V)", "OM_LED_RED", False, ["red", "SMD", "0805"]),
        ("led-0805-green", "LED Green 0805", "SMD 0805 green indicator LED (Vf ~2.15 V)", "OM_LED_GREEN", False, ["green", "SMD", "0805"]),
        ("led-0805-blue", "LED Blue 0805", "SMD 0805 blue indicator LED (Vf ~3.1 V)", "OM_LED_BLUE", False, ["blue", "SMD", "0805"]),
        ("led-hp-white-1w", "LED High-Power White 1W", "1 W 350 mA high-power white LED (Vf ~3.25 V)", "OM_LED_HPWHITE", False, ["high-power", "white", "1W"]),
    ]
    for pid, name, desc, entry, is_def, tags in leds:
        add(
            folder="indicators", part_id=pid, name=name, category="Indicators",
            description=f"{desc}. Generic SPICE model.",
            tags=["led", "indicator", "opto", "approximate-model", *tags], prefix="D",
            symbol="Diode-COM-LED", default=is_def, sim_kind="model", spice_prefix="D",
            model_file="models/diodes/leds-opto.lib", entry=entry,
        )
    for pid, name, desc, entry, is_def in [
        ("bb910", "BB910", "VHF hyperabrupt varactor tuning diode (C0 ~55 pF)", "OM_VARICAP_MED", True),
        ("mv209", "MV209", "General-purpose silicon varicap diode (C0 ~22 pF)", "OM_VARICAP_LOW", False),
        ("bb139", "BB139", "Wide-ratio AM/FM varactor diode (C0 ~120 pF)", "OM_VARICAP_HIGH", False),
    ]:
        add(
            folder="diodes", part_id=pid, name=name, category="Diodes",
            description=f"{desc}. Generic SPICE approximation.",
            tags=["diode", "varicap", "varactor", "tuning", "approximate-model"], prefix="D",
            symbol="Diode-COM-Varicap", default=is_def, sim_kind="model", spice_prefix="D",
            model_file="models/diodes/leds-opto.lib", entry=entry,
        )

    # =========================================================================
    # 5. NPN & PNP TRANSISTORS & DARLINGTONS (46 parts)
    # =========================================================================
    bjts = [
        ("2n3904", "2N3904", "40 V 200 mA general-purpose NPN transistor (TO-92)", "NPN", "OM_NPN_SS_GP", ["2N3904", "small-signal", "TO-92"]),
        ("mmbt3904", "MMBT3904", "40 V 200 mA SMD general-purpose NPN transistor (SOT-23)", "NPN", "OM_NPN_SS_GP", ["MMBT3904", "SMD", "SOT-23"]),
        ("2n2222a", "2N2222A", "40 V 800 mA switching NPN transistor (TO-18)", "NPN", "OM_NPN_SS_SW", ["2N2222", "switching", "800mA"]),
        ("pn2222a", "PN2222A", "40 V 600 mA switching NPN transistor (TO-92)", "NPN", "OM_NPN_SS_SW", ["PN2222A", "switching", "TO-92"]),
        ("mmbt2222a", "MMBT2222A", "40 V 600 mA SMD switching NPN transistor (SOT-23)", "NPN", "OM_NPN_SS_SW", ["MMBT2222A", "SMD", "SOT-23"]),
        ("2n4401", "2N4401", "40 V 600 mA general-purpose NPN transistor (TO-92)", "NPN", "OM_NPN_SS_SW", ["2N4401", "switching"]),
        ("bc337-25", "BC337-25", "45 V 800 mA NPN transistor, gain group 25 (TO-92)", "NPN", "OM_NPN_SS_SW", ["BC337", "800mA"]),
        ("bc337-40", "BC337-40", "45 V 800 mA NPN transistor, gain group 40 (TO-92)", "NPN", "OM_NPN_LN", ["BC337", "high-gain"]),
        ("bc547a", "BC547A", "45 V 100 mA NPN transistor, gain group A (TO-92)", "NPN", "OM_NPN_SS_GP", ["BC547", "small-signal"]),
        ("bc548b", "BC548B", "30 V 100 mA NPN transistor, gain group B (TO-92)", "NPN", "OM_NPN_SS_GP", ["BC548", "small-signal"]),
        ("bc548c", "BC548C", "30 V 100 mA high-gain NPN transistor (TO-92)", "NPN", "OM_NPN_LN", ["BC548", "high-gain"]),
        ("s8050", "S8050", "25 V 700 mA general-purpose NPN transistor (TO-92)", "NPN", "OM_NPN_SS_SW", ["S8050", "700mA"]),
        ("ss9013", "SS9013", "25 V 500 mA audio/driver NPN transistor (TO-92)", "NPN", "OM_NPN_SS_SW", ["SS9013", "audio"]),
        ("ss9014", "SS9014", "45 V 100 mA low-noise NPN transistor (TO-92)", "NPN", "OM_NPN_LN", ["SS9014", "low-noise"]),
        ("2n5088", "2N5088", "30 V 50 mA high-gain low-noise NPN transistor", "NPN", "OM_NPN_LN", ["2N5088", "low-noise", "audio"]),
        ("2sc1815", "2SC1815", "50 V 150 mA audio frequency NPN transistor", "NPN", "OM_NPN_LN", ["2SC1815", "audio"]),
        ("2n5551", "2N5551", "160 V 600 mA high-voltage NPN transistor (TO-92)", "NPN", "OM_NPN_HV", ["2N5551", "high-voltage"]),
        ("mpsa42", "MPSA42", "300 V 500 mA high-voltage NPN transistor (TO-92)", "NPN", "OM_NPN_HV", ["MPSA42", "300V", "high-voltage"]),
        ("2n2369", "2N2369", "15 V 200 mA high-speed saturated NPN switch", "NPN", "OM_NPN_RF", ["2N2369", "RF", "fast"]),
        ("mpsh10", "MPSH10", "25 V 650 MHz VHF/UHF RF NPN transistor", "NPN", "OM_NPN_RF", ["MPSH10", "RF", "VHF"]),
        ("bd139", "BD139", "80 V 1.5 A medium-power NPN transistor (TO-126)", "NPN", "OM_NPN_MED", ["BD139", "medium-power", "TO-126"]),
        ("tip31c", "TIP31C", "100 V 3 A power NPN transistor (TO-220)", "NPN", "OM_NPN_MED", ["TIP31C", "power", "TO-220"]),
        ("tip41c", "TIP41C", "100 V 6 A power NPN transistor (TO-220)", "NPN", "OM_NPN_MED", ["TIP41C", "power", "TO-220"]),
        ("2n3055", "2N3055", "60 V 15 A high-power NPN transistor (TO-3)", "NPN", "OM_NPN_PWR", ["2N3055", "high-power", "15A"]),
        ("mje3055t", "MJE3055T", "60 V 10 A high-power NPN transistor (TO-220)", "NPN", "OM_NPN_PWR", ["MJE3055", "power", "TO-220"]),
        ("2sc5200", "2SC5200", "230 V 15 A audio power NPN transistor (TO-264)", "NPN", "OM_NPN_PWR", ["2SC5200", "audio", "power"]),
        ("2n3906", "2N3906", "40 V 200 mA general-purpose PNP transistor (TO-92)", "PNP", "OM_PNP_SS_GP", ["2N3906", "small-signal", "TO-92"]),
        ("mmbt3906", "MMBT3906", "40 V 200 mA SMD general-purpose PNP transistor (SOT-23)", "PNP", "OM_PNP_SS_GP", ["MMBT3906", "SMD", "SOT-23"]),
        ("2n2907a", "2N2907A", "60 V 600 mA switching PNP transistor (TO-18)", "PNP", "OM_PNP_SS_SW", ["2N2907", "switching"]),
        ("pn2907a", "PN2907A", "60 V 600 mA switching PNP transistor (TO-92)", "PNP", "OM_PNP_SS_SW", ["PN2907A", "switching"]),
        ("2n4403", "2N4403", "40 V 600 mA general-purpose PNP transistor (TO-92)", "PNP", "OM_PNP_SS_SW", ["2N4403", "switching"]),
        ("bc327-25", "BC327-25", "45 V 800 mA PNP transistor, gain group 25 (TO-92)", "PNP", "OM_PNP_SS_SW", ["BC327", "800mA"]),
        ("bc327-40", "BC327-40", "45 V 800 mA high-gain PNP transistor (TO-92)", "PNP", "OM_PNP_LN", ["BC327", "high-gain"]),
        ("s8550", "S8550", "25 V 700 mA general-purpose PNP transistor (TO-92)", "PNP", "OM_PNP_SS_SW", ["S8550", "700mA"]),
        ("ss9015", "SS9015", "45 V 100 mA low-noise PNP transistor (TO-92)", "PNP", "OM_PNP_LN", ["SS9015", "low-noise"]),
        ("2n5087", "2N5087", "50 V 50 mA high-gain low-noise PNP transistor", "PNP", "OM_PNP_LN", ["2N5087", "low-noise", "audio"]),
        ("2sa1015", "2SA1015", "50 V 150 mA audio frequency PNP transistor", "PNP", "OM_PNP_LN", ["2SA1015", "audio"]),
        ("2n5401", "2N5401", "150 V 600 mA high-voltage PNP transistor (TO-92)", "PNP", "OM_PNP_HV", ["2N5401", "high-voltage"]),
        ("mpsa92", "MPSA92", "300 V 500 mA high-voltage PNP transistor (TO-92)", "PNP", "OM_PNP_HV", ["MPSA92", "300V", "high-voltage"]),
        ("bd140", "BD140", "80 V 1.5 A medium-power PNP transistor (TO-126)", "PNP", "OM_PNP_MED", ["BD140", "medium-power", "TO-126"]),
        ("tip32c", "TIP32C", "100 V 3 A power PNP transistor (TO-220)", "PNP", "OM_PNP_MED", ["TIP32C", "power", "TO-220"]),
        ("tip42c", "TIP42C", "100 V 6 A power PNP transistor (TO-220)", "PNP", "OM_PNP_MED", ["TIP42C", "power", "TO-220"]),
        ("mj2955", "MJ2955", "60 V 15 A high-power PNP transistor (TO-3)", "PNP", "OM_PNP_PWR", ["MJ2955", "high-power", "15A"]),
        ("mje2955t", "MJE2955T", "60 V 10 A high-power PNP transistor (TO-220)", "PNP", "OM_PNP_PWR", ["MJE2955", "power", "TO-220"]),
        ("2sa1943", "2SA1943", "230 V 15 A audio power PNP transistor (TO-264)", "PNP", "OM_PNP_PWR", ["2SA1943", "audio", "power"]),
    ]
    for pid, name, desc, pol, entry, tags in bjts:
        add(
            folder="transistors", part_id=pid, name=name, category="Transistors",
            description=f"{desc}. Generic SPICE approximation.",
            tags=["bjt", pol.lower(), "transistor", "approximate-model", *tags], prefix="Q",
            symbol=f"Transistor-COM-BJT-{pol}", sim_kind="model", spice_prefix="Q",
            model_file="models/transistors/bjt-families.lib", entry=entry,
        )
    # Darlingtons (6 parts)
    for pid, name, desc, sym, entry, is_def, tags in [
        ("tip120", "TIP120", "60 V 5 A NPN power Darlington transistor (TO-220)", "Transistor-COM-Darlington-NPN", "OM_DARL_NPN_PWR", True, ["darlington", "npn", "power"]),
        ("tip122", "TIP122", "100 V 5 A NPN power Darlington transistor (TO-220)", "Transistor-COM-Darlington-NPN", "OM_DARL_NPN_PWR", False, ["darlington", "npn", "power"]),
        ("mpsa13", "MPSA13", "30 V 500 mA NPN small-signal Darlington transistor", "Transistor-COM-Darlington-NPN", "OM_DARL_NPN_SS", False, ["darlington", "npn", "high-gain"]),
        ("bc517", "BC517", "30 V 1 A NPN Darlington transistor (TO-92)", "Transistor-COM-Darlington-NPN", "OM_DARL_NPN_SS", False, ["darlington", "npn", "TO-92"]),
        ("tip125", "TIP125", "60 V 5 A PNP power Darlington transistor (TO-220)", "Transistor-COM-Darlington-PNP", "OM_DARL_PNP_PWR", True, ["darlington", "pnp", "power"]),
        ("tip127", "TIP127", "100 V 5 A PNP power Darlington transistor (TO-220)", "Transistor-COM-Darlington-PNP", "OM_DARL_PNP_PWR", False, ["darlington", "pnp", "power"]),
    ]:
        add(
            folder="transistors", part_id=pid, name=name, category="Transistors",
            description=f"{desc}. Behavioural SPICE macromodel.",
            tags=["transistor", "bjt", "behavioural-model", *tags], prefix="Q",
            symbol=sym, default=is_def, sim_kind="subckt",
            model_file="models/transistors/bjt-families.lib", entry=entry,
        )

    # =========================================================================
    # 6. MOSFETs (40 parts)
    # =========================================================================
    mosfets = [
        ("2n7000", "2N7000", "60 V 200 mA N-channel logic-level MOSFET (TO-92)", "N", "OM_NMOS_SS", ["2N7000", "small-signal", "TO-92"]),
        ("2n7002", "2N7002", "60 V 300 mA SMD N-channel MOSFET (SOT-23)", "N", "OM_NMOS_SS", ["2N7002", "SMD", "SOT-23"]),
        ("bs170", "BS170", "60 V 500 mA N-channel enhancement MOSFET (TO-92)", "N", "OM_NMOS_SS", ["BS170", "small-signal", "TO-92"]),
        ("bss138", "BSS138", "50 V 220 mA logic-level N-channel MOSFET (SOT-23)", "N", "OM_NMOS_SS", ["BSS138", "level-shifter", "SMD"]),
        ("ao3400a", "AO3400A", "30 V 5.7 A low-threshold N-channel MOSFET (SOT-23)", "N", "OM_NMOS_SMD_LL", ["AO3400", "logic-level", "SMD"]),
        ("si2302", "SI2302", "20 V 2.8 A low-Vgs N-channel MOSFET (SOT-23)", "N", "OM_NMOS_SMD_LL", ["SI2302", "logic-level", "SMD"]),
        ("irlml2502", "IRLML2502", "20 V 4.2 A logic-level N-channel MOSFET (SOT-23)", "N", "OM_NMOS_SMD_LL", ["IRLML2502", "logic-level", "SMD"]),
        ("dmg2302u", "DMG2302U", "20 V 2.8 A SMD N-channel MOSFET (SOT-23)", "N", "OM_NMOS_SMD_LL", ["DMG2302", "SMD"]),
        ("irlz44n", "IRLZ44N", "55 V 47 A logic-level power N-channel MOSFET (TO-220)", "N", "OM_NMOS_PWR_LL", ["IRLZ44N", "logic-level", "power", "TO-220"]),
        ("irlz34n", "IRLZ34N", "55 V 30 A logic-level power N-channel MOSFET (TO-220)", "N", "OM_NMOS_PWR_LL", ["IRLZ34N", "logic-level", "power"]),
        ("fqp30n06l", "FQP30N06L", "60 V 32 A logic-level power N-channel MOSFET (TO-220)", "N", "OM_NMOS_PWR_LL", ["FQP30N06L", "logic-level", "power"]),
        ("stp55nf06l", "STP55NF06L", "60 V 55 A logic-level power N-channel MOSFET (TO-220)", "N", "OM_NMOS_PWR_LL", ["STP55NF06L", "logic-level", "power"]),
        ("irl540n", "IRL540N", "100 V 36 A logic-level power N-channel MOSFET (TO-220)", "N", "OM_NMOS_PWR_LL", ["IRL540N", "logic-level", "100V"]),
        ("irlb8721", "IRLB8721", "30 V 62 A low-Rds logic-level N-channel MOSFET", "N", "OM_NMOS_PWR_LL", ["IRLB8721", "logic-level", "power"]),
        ("irfz44n", "IRFZ44N", "55 V 49 A power N-channel MOSFET (TO-220)", "N", "OM_NMOS_PWR_STD", ["IRFZ44N", "power", "TO-220"]),
        ("irf540n", "IRF540N", "100 V 33 A power N-channel MOSFET (TO-220)", "N", "OM_NMOS_PWR_STD", ["IRF540N", "power", "100V"]),
        ("irf530n", "IRF530N", "100 V 17 A power N-channel MOSFET (TO-220)", "N", "OM_NMOS_PWR_STD", ["IRF530N", "power", "100V"]),
        ("irf520n", "IRF520N", "100 V 9.7 A power N-channel MOSFET (TO-220)", "N", "OM_NMOS_PWR_STD", ["IRF520N", "power"]),
        ("irf3205", "IRF3205", "55 V 110 A ultra-low-Rds power N-channel MOSFET", "N", "OM_NMOS_PWR_STD", ["IRF3205", "high-current", "power"]),
        ("irf3710", "IRF3710", "100 V 57 A power N-channel MOSFET (TO-220)", "N", "OM_NMOS_PWR_STD", ["IRF3710", "power"]),
        ("irf1404", "IRF1404", "40 V 162 A high-current N-channel MOSFET", "N", "OM_NMOS_PWR_STD", ["IRF1404", "high-current"]),
        ("irf640n", "IRF640N", "200 V 18 A high-voltage N-channel MOSFET (TO-220)", "N", "OM_NMOS_PWR_HV", ["IRF640", "200V", "high-voltage"]),
        ("irf740", "IRF740", "400 V 10 A high-voltage N-channel MOSFET (TO-220)", "N", "OM_NMOS_PWR_HV", ["IRF740", "400V", "high-voltage"]),
        ("irf840", "IRF840", "500 V 8 A high-voltage N-channel MOSFET (TO-220)", "N", "OM_NMOS_PWR_HV", ["IRF840", "500V", "high-voltage"]),
        ("stp10nk60z", "STP10NK60Z", "600 V 10 A power N-channel MOSFET (TO-220)", "N", "OM_NMOS_PWR_HV", ["600V", "high-voltage", "SMPS"]),
        ("bs250", "BS250", "45 V 180 mA P-channel enhancement MOSFET (TO-92)", "P", "OM_PMOS_SS", ["BS250", "small-signal", "TO-92"]),
        ("bss84", "BSS84", "50 V 130 mA SMD P-channel MOSFET (SOT-23)", "P", "OM_PMOS_SS", ["BSS84", "SMD", "SOT-23"]),
        ("zvp2106a", "ZVP2106A", "60 V 280 mA P-channel enhancement MOSFET (TO-92)", "P", "OM_PMOS_SS", ["ZVP2106A", "small-signal"]),
        ("ao3401a", "AO3401A", "30 V 4.0 A low-threshold P-channel MOSFET (SOT-23)", "P", "OM_PMOS_SMD_LL", ["AO3401", "logic-level", "SMD"]),
        ("si2301", "SI2301", "20 V 2.3 A low-Vgs P-channel MOSFET (SOT-23)", "P", "OM_PMOS_SMD_LL", ["SI2301", "logic-level", "SMD"]),
        ("irlml6402", "IRLML6402", "20 V 3.7 A logic-level P-channel MOSFET (SOT-23)", "P", "OM_PMOS_SMD_LL", ["IRLML6402", "logic-level", "SMD"]),
        ("dmg2305ux", "DMG2305UX", "20 V 4.2 A SMD P-channel MOSFET (SOT-23)", "P", "OM_PMOS_SMD_LL", ["DMG2305", "SMD"]),
        ("si2307", "SI2307", "30 V 3.2 A SMD P-channel MOSFET (SOT-23)", "P", "OM_PMOS_SMD_LL", ["SI2307", "SMD"]),
        ("irf9540n", "IRF9540N", "100 V 23 A power P-channel MOSFET (TO-220)", "P", "OM_PMOS_PWR", ["IRF9540", "power", "TO-220"]),
        ("irf9530n", "IRF9530N", "100 V 14 A power P-channel MOSFET (TO-220)", "P", "OM_PMOS_PWR", ["IRF9530", "power"]),
        ("irf9z34n", "IRF9Z34N", "55 V 19 A power P-channel MOSFET (TO-220)", "P", "OM_PMOS_PWR", ["IRF9Z34N", "power"]),
        ("irf4905", "IRF4905", "55 V 74 A high-current P-channel MOSFET (TO-220)", "P", "OM_PMOS_PWR", ["IRF4905", "high-current", "power"]),
        ("fqp27p06", "FQP27P06", "60 V 27 A power P-channel MOSFET (TO-220)", "P", "OM_PMOS_PWR", ["FQP27P06", "power"]),
        ("ndp6020p", "NDP6020P", "20 V 24 A logic-level P-channel MOSFET (TO-220)", "P", "OM_PMOS_SMD_LL", ["NDP6020P", "logic-level", "power"]),
        ("spp80p06p", "SPP80P06P", "60 V 80 A high-current P-channel MOSFET (TO-220)", "P", "OM_PMOS_PWR", ["SPP80P06P", "high-current"]),
    ]
    for pid, name, desc, ch, entry, tags in mosfets:
        sym = f"Transistor-COM-MOSFET-{ch}-Enhancement"
        ch_tag = "n-channel" if ch == "N" else "p-channel"
        add(
            folder="transistors", part_id=pid, name=name, category="Transistors",
            description=f"{desc}. Generic Level-1 SPICE approximation.",
            tags=["mosfet", ch_tag, "fet", "transistor", "approximate-model", *tags],
            prefix="M", symbol=sym, sim_kind="subckt",
            model_file="models/transistors/mosfet-families.lib", entry=entry,
        )

    # =========================================================================
    # 7. JFETs (14 parts)
    # =========================================================================
    jfets = [
        ("j201", "J201", "40 V low-Idss N-channel audio JFET (TO-92)", "N", "OM_NJFET_LOW", True, ["audio", "guitar", "low-noise"]),
        ("j202", "J202", "40 V medium-Idss N-channel JFET (TO-92)", "N", "OM_NJFET_GP", False, ["audio", "general-purpose"]),
        ("j309", "J309", "25 V VHF/UHF amplifier N-channel JFET (TO-92)", "N", "OM_NJFET_HF", False, ["RF", "VHF"]),
        ("j310", "J310", "25 V high-Idss RF N-channel JFET (TO-92)", "N", "OM_NJFET_HF", False, ["RF", "VHF", "high-Idss"]),
        ("2n5457", "2N5457", "25 V general-purpose N-channel JFET (TO-92)", "N", "OM_NJFET_GP", False, ["audio", "general-purpose"]),
        ("2n5458", "2N5458", "25 V general-purpose N-channel JFET (TO-92)", "N", "OM_NJFET_GP", False, ["audio", "general-purpose"]),
        ("2n5459", "2N5459", "25 V high-Idss N-channel JFET (TO-92)", "N", "OM_NJFET_HF", False, ["audio", "analog-switch"]),
        ("2n3819", "2N3819", "25 V VHF/RF N-channel JFET (TO-92)", "N", "OM_NJFET_HF", False, ["RF", "oscillator"]),
        ("mpf102", "MPF102", "25 V VHF amplifier N-channel JFET (TO-92)", "N", "OM_NJFET_HF", False, ["RF", "VHF", "amplifier"]),
        ("bf245a", "BF245A", "30 V N-channel JFET, low-Idss group A", "N", "OM_NJFET_LOW", False, ["RF", "audio"]),
        ("bf245b", "BF245B", "30 V N-channel JFET, mid-Idss group B", "N", "OM_NJFET_GP", False, ["RF", "audio"]),
        ("bf245c", "BF245C", "30 V N-channel JFET, high-Idss group C", "N", "OM_NJFET_HF", False, ["RF", "audio"]),
        ("j174", "J174", "30 V P-channel JFET switch (TO-92)", "P", "OM_PJFET_GP", True, ["p-channel", "switch"]),
        ("j175", "J175", "30 V P-channel JFET switch/amplifier (TO-92)", "P", "OM_PJFET_GP", False, ["p-channel", "switch"]),
        ("j176", "J176", "30 V P-channel JFET (TO-92)", "P", "OM_PJFET_GP", False, ["p-channel"]),
        ("j177", "J177", "30 V low-Vp P-channel JFET (TO-92)", "P", "OM_PJFET_GP", False, ["p-channel", "audio"]),
    ]
    for pid, name, desc, ch, entry, is_def, tags in jfets:
        sym = f"Transistor-Omnia-JFET-{ch}"
        add(
            folder="transistors", part_id=pid, name=name, category="Transistors",
            description=f"{desc}. Behavioural SPICE JFET approximation.",
            tags=["jfet", "fet", "transistor", "behavioural-model", *tags], prefix="J",
            symbol=sym, default=is_def, sim_kind="subckt",
            model_file="models/transistors/jfet-thyristor.lib", entry=entry,
        )

    # =========================================================================
    # 8. THYRISTORS & TRIACs (12 parts)
    # =========================================================================
    for pid, name, desc, sym, entry, is_def, tags in [
        ("2n5060", "2N5060", "30 V 0.8 A sensitive-gate SCR thyristor (TO-92)", "Thyristor-Omnia-SCR", "OM_SCR_SENS", True, ["scr", "thyristor", "sensitive-gate"]),
        ("2n5064", "2N5064", "200 V 0.8 A sensitive-gate SCR thyristor (TO-92)", "Thyristor-Omnia-SCR", "OM_SCR_SENS", False, ["scr", "thyristor"]),
        ("mcr100-6", "MCR100-6", "400 V 0.8 A sensitive-gate SCR thyristor (TO-92)", "Thyristor-Omnia-SCR", "OM_SCR_SENS", False, ["scr", "thyristor"]),
        ("c106d", "C106D", "400 V 4 A sensitive-gate SCR thyristor (TO-126)", "Thyristor-Omnia-SCR", "OM_SCR_STD", False, ["scr", "thyristor", "4A"]),
        ("bt151-500r", "BT151-500R", "500 V 12 A power SCR thyristor (TO-220)", "Thyristor-Omnia-SCR", "OM_SCR_STD", False, ["scr", "thyristor", "12A"]),
        ("tic106d", "TIC106D", "400 V 5 A power SCR thyristor (TO-220)", "Thyristor-Omnia-SCR", "OM_SCR_STD", False, ["scr", "thyristor", "5A"]),
        ("bt136-600", "BT136-600", "600 V 4 A AC TRIAC (TO-220)", "Thyristor-Omnia-TRIAC", "OM_TRIAC", True, ["triac", "ac-switch", "4A"]),
        ("bt137-600", "BT137-600", "600 V 8 A AC TRIAC (TO-220)", "Thyristor-Omnia-TRIAC", "OM_TRIAC", False, ["triac", "ac-switch", "8A"]),
        ("bt138-600", "BT138-600", "600 V 12 A AC TRIAC (TO-220)", "Thyristor-Omnia-TRIAC", "OM_TRIAC", False, ["triac", "ac-switch", "12A"]),
        ("bt139-600", "BT139-600", "600 V 16 A AC TRIAC (TO-220)", "Thyristor-Omnia-TRIAC", "OM_TRIAC", False, ["triac", "ac-switch", "16A"]),
        ("bta16-600b", "BTA16-600B", "600 V 16 A insulated-tab TRIAC (TO-220)", "Thyristor-Omnia-TRIAC", "OM_TRIAC", False, ["triac", "16A", "dimmer"]),
        ("mac97a6", "MAC97A6", "400 V 0.6 A logic-level small-signal TRIAC (TO-92)", "Thyristor-Omnia-TRIAC", "OM_TRIAC", False, ["triac", "small-signal"]),
    ]:
        add(
            folder="transistors", part_id=pid, name=name, category="Thyristors",
            description=f"{desc}. Behavioural regenerative SPICE model.",
            tags=["power-control", "behavioural-model", *tags], prefix="Q",
            symbol=sym, default=is_def, sim_kind="subckt",
            model_file="models/transistors/jfet-thyristor.lib", entry=entry,
        )

    # =========================================================================
    # 9. OPERATIONAL AMPLIFIERS (32 parts)
    # =========================================================================
    opamps = [
        ("lm358", "LM358", "Dual single-supply general-purpose op-amp (1 MHz GBW)", "OM_OPAMP_LM358", ["12", "0"], ["single-supply", "dual"]),
        ("lm324", "LM324", "Quad single-supply general-purpose op-amp (1 MHz GBW)", "OM_OPAMP_LM358", ["12", "0"], ["single-supply", "quad"]),
        ("lm258", "LM258", "Industrial dual single-supply op-amp", "OM_OPAMP_LM358", ["12", "0"], ["single-supply", "dual"]),
        ("lm2904", "LM2904", "Automotive dual single-supply op-amp", "OM_OPAMP_LM358", ["12", "0"], ["single-supply", "dual"]),
        ("lm741", "LM741", "Classic general-purpose bipolar op-amp (1 MHz GBW)", "OM_OPAMP_741", ["15", "-15"], ["classic", "bipolar"]),
        ("ua741", "uA741", "Classic general-purpose bipolar op-amp (DIP-8)", "OM_OPAMP_741", ["15", "-15"], ["classic", "bipolar"]),
        ("rc4558", "RC4558", "Dual general-purpose audio bipolar op-amp", "OM_OPAMP_741", ["15", "-15"], ["audio", "dual"]),
        ("njm4580", "NJM4580", "Dual low-noise audio bipolar op-amp", "OM_OPAMP_AUDIO", ["15", "-15"], ["audio", "low-noise"]),
        ("tl071", "TL071", "Single low-noise JFET-input op-amp (3 MHz GBW)", "OM_OPAMP_TL07X", ["15", "-15"], ["jfet", "audio", "single"]),
        ("tl072", "TL072", "Dual low-noise JFET-input op-amp (3 MHz GBW)", "OM_OPAMP_TL07X", ["15", "-15"], ["jfet", "audio", "dual"]),
        ("tl074", "TL074", "Quad low-noise JFET-input op-amp (3 MHz GBW)", "OM_OPAMP_TL07X", ["15", "-15"], ["jfet", "audio", "quad"]),
        ("tl081", "TL081", "Single general-purpose JFET-input op-amp", "OM_OPAMP_TL07X", ["15", "-15"], ["jfet", "single"]),
        ("tl082", "TL082", "Dual general-purpose JFET-input op-amp", "OM_OPAMP_TL07X", ["15", "-15"], ["jfet", "dual"]),
        ("tl084", "TL084", "Quad general-purpose JFET-input op-amp", "OM_OPAMP_TL07X", ["15", "-15"], ["jfet", "quad"]),
        ("lf353", "LF353", "Dual wide-bandwidth JFET-input op-amp (4 MHz GBW)", "OM_OPAMP_TL07X", ["15", "-15"], ["jfet", "wideband"]),
        ("lf356", "LF356", "Single wideband JFET-input op-amp (5 MHz GBW)", "OM_OPAMP_TL07X", ["15", "-15"], ["jfet", "wideband"]),
        ("lf411", "LF411", "Low-offset JFET-input precision op-amp", "OM_OPAMP_TL07X", ["15", "-15"], ["jfet", "low-offset"]),
        ("ne5532", "NE5532", "Dual ultra-low-noise audio op-amp (10 MHz GBW)", "OM_OPAMP_AUDIO", ["15", "-15"], ["audio", "low-noise", "dual"]),
        ("ne5534", "NE5534", "Single ultra-low-noise audio op-amp (10 MHz GBW)", "OM_OPAMP_AUDIO", ["15", "-15"], ["audio", "low-noise"]),
        ("opa2134", "OPA2134", "Dual high-performance FET-input audio op-amp (8 MHz)", "OM_OPAMP_AUDIO", ["15", "-15"], ["audio", "hifi", "dual"]),
        ("opa2132", "OPA2132", "Dual precision FET-input audio op-amp (8 MHz)", "OM_OPAMP_AUDIO", ["15", "-15"], ["audio", "precision"]),
        ("mcp6001", "MCP6001", "Single 1 MHz rail-to-rail CMOS op-amp (1.8-6 V)", "OM_OPAMP_RRIO", ["5", "0"], ["rrio", "cmos", "low-voltage"]),
        ("mcp6002", "MCP6002", "Dual 1 MHz rail-to-rail CMOS op-amp (1.8-6 V)", "OM_OPAMP_RRIO", ["5", "0"], ["rrio", "cmos", "dual"]),
        ("mcp6004", "MCP6004", "Quad 1 MHz rail-to-rail CMOS op-amp (1.8-6 V)", "OM_OPAMP_RRIO", ["5", "0"], ["rrio", "cmos", "quad"]),
        ("mcp602", "MCP602", "Dual 2.8 MHz rail-to-rail output CMOS op-amp", "OM_OPAMP_RRIO", ["5", "0"], ["rrio", "cmos"]),
        ("lmv358", "LMV358", "Low-voltage dual rail-to-rail output op-amp (2.7-5.5 V)", "OM_OPAMP_RRIO", ["5", "0"], ["rrio", "low-voltage"]),
        ("tlv2372", "TLV2372", "Dual 3 MHz rail-to-rail I/O CMOS op-amp", "OM_OPAMP_RRIO", ["5", "0"], ["rrio", "cmos"]),
        ("opa340", "OPA340", "Single 5.5 MHz rail-to-rail CMOS op-amp", "OM_OPAMP_RRIO", ["5", "0"], ["rrio", "precision"]),
        ("ad8605", "AD8605", "Precision 10 MHz low-noise rail-to-rail CMOS op-amp", "OM_OPAMP_RRIO", ["5", "0"], ["rrio", "precision"]),
        ("ad8051", "AD8051", "Low-cost 110 MHz high-speed rail-to-rail op-amp", "OM_OPAMP_HSPEED", ["5", "-5"], ["high-speed", "video"]),
        ("op07", "OP07", "Ultra-low-offset precision bipolar op-amp", "OM_OPAMP_PREC", ["15", "-15"], ["precision", "low-offset"]),
        ("ad820", "AD820", "Single-supply rail-to-rail FET-input precision op-amp", "OM_OPAMP_PREC", ["15", "0"], ["precision", "single-supply"]),
    ]
    for pid, name, desc, entry, implicit, tags in opamps:
        add(
            folder="opamps", part_id=pid, name=name, category="Op-Amps",
            description=f"{desc}. Behavioural SPICE macromodel.",
            tags=["opamp", "analog", "amplifier", "behavioural-model", *tags], prefix="U",
            symbol="IC-COM-OpAmp", sim_kind="subckt",
            model_file="models/opamps/opamp-families.lib", entry=entry,
            sim_pins=["3", "2", "8", "4", "1"],
            supply=(["8", "4"], implicit),
        )

    # =========================================================================
    # 10. COMPARATORS (10 parts)
    # =========================================================================
    comparators = [
        ("lm393", "LM393", "Dual low-power open-collector voltage comparator", "OM_COMP_OC", True, ["open-collector", "dual"]),
        ("lm339", "LM339", "Quad low-power open-collector voltage comparator", "OM_COMP_OC", False, ["open-collector", "quad"]),
        ("lm311", "LM311", "Fast differential voltage comparator with strobe", "OM_COMP_OC", False, ["open-collector", "fast"]),
        ("lm2903", "LM2903", "Automotive dual open-collector comparator", "OM_COMP_OC", False, ["open-collector", "dual"]),
        ("lm2901", "LM2901", "Automotive quad open-collector comparator", "OM_COMP_OC", False, ["open-collector", "quad"]),
        ("tlc3702", "TLC3702", "Dual micropower LinCMOS push-pull comparator", "OM_COMP_PP", False, ["push-pull", "cmos"]),
        ("tlv3701", "TLV3701", "Nanopower push-pull rail-to-rail comparator", "OM_COMP_PP", False, ["push-pull", "low-power"]),
        ("mcp6541", "MCP6541", "1.6 V push-pull sub-microamp comparator", "OM_COMP_PP", False, ["push-pull", "cmos"]),
        ("max9030", "MAX9030", "Low-cost single-supply push-pull comparator", "OM_COMP_PP", False, ["push-pull"]),
        ("lt1011", "LT1011", "Precision fast open-collector comparator", "OM_COMP_OC", False, ["open-collector", "precision"]),
    ]
    for pid, name, desc, entry, is_def, tags in comparators:
        add(
            folder="opamps", part_id=pid, name=name, category="Comparators",
            description=f"{desc}. Behavioural SPICE macromodel.",
            tags=["comparator", "analog", "behavioural-model", *tags], prefix="U",
            symbol="IC-COM-Comparator", default=is_def, sim_kind="subckt",
            model_file="models/opamps/opamp-families.lib", entry=entry,
            sim_pins=["3", "2", "1"],
        )

    # =========================================================================
    # 11. LINEAR VOLTAGE REGULATORS (29 parts)
    # =========================================================================
    lin_regs = [
        ("lm7805", "LM7805", "+5 V 1 A fixed positive linear regulator (TO-220)", "OM_REG_POS_5V", True, ["5V", "7805", "1A"]),
        ("lm7806", "LM7806", "+6 V 1 A fixed positive linear regulator (TO-220)", "OM_REG_POS_6V", False, ["6V", "7806"]),
        ("lm7808", "LM7808", "+8 V 1 A fixed positive linear regulator (TO-220)", "OM_REG_POS_8V", False, ["8V", "7808"]),
        ("lm7809", "LM7809", "+9 V 1 A fixed positive linear regulator (TO-220)", "OM_REG_POS_9V", False, ["9V", "7809"]),
        ("lm7812", "LM7812", "+12 V 1 A fixed positive linear regulator (TO-220)", "OM_REG_POS_12V", False, ["12V", "7812", "1A"]),
        ("lm7815", "LM7815", "+15 V 1 A fixed positive linear regulator (TO-220)", "OM_REG_POS_15V", False, ["15V", "7815"]),
        ("lm7818", "LM7818", "+18 V 1 A fixed positive linear regulator (TO-220)", "OM_REG_POS_18V", False, ["18V", "7818"]),
        ("lm7824", "LM7824", "+24 V 1 A fixed positive linear regulator (TO-220)", "OM_REG_POS_24V", False, ["24V", "7824"]),
        ("78l05", "78L05", "+5 V 100 mA positive linear regulator (TO-92)", "OM_REG_POS_5V", False, ["5V", "100mA", "TO-92"]),
        ("78l09", "78L09", "+9 V 100 mA positive linear regulator (TO-92)", "OM_REG_POS_9V", False, ["9V", "100mA", "TO-92"]),
        ("78l12", "78L12", "+12 V 100 mA positive linear regulator (TO-92)", "OM_REG_POS_12V", False, ["12V", "100mA", "TO-92"]),
        ("lm7905", "LM7905", "-5 V 1 A fixed negative linear regulator (TO-220)", "OM_REG_NEG_5V", False, ["-5V", "7905", "negative"]),
        ("lm7912", "LM7912", "-12 V 1 A fixed negative linear regulator (TO-220)", "OM_REG_NEG_12V", False, ["-12V", "7912", "negative"]),
        ("lm7915", "LM7915", "-15 V 1 A fixed negative linear regulator (TO-220)", "OM_REG_NEG_15V", False, ["-15V", "7915", "negative"]),
        ("79l05", "79L05", "-5 V 100 mA negative linear regulator (TO-92)", "OM_REG_NEG_5V", False, ["-5V", "negative", "TO-92"]),
        ("lm317", "LM317", "1.25-37 V 1.5 A adjustable positive linear regulator", "OM_REG_ADJ_POS", False, ["adjustable", "LM317", "1.5A"]),
        ("lm337", "LM337", "-1.25 to -37 V 1.5 A adjustable negative regulator", "OM_REG_ADJ_NEG", False, ["adjustable", "LM337", "negative"]),
        ("ams1117-1.8", "AMS1117-1.8", "+1.8 V 1 A LDO linear regulator (SOT-223)", "OM_REG_POS_1V8", False, ["LDO", "1.8V", "SMD"]),
        ("ams1117-2.5", "AMS1117-2.5", "+2.5 V 1 A LDO linear regulator (SOT-223)", "OM_REG_POS_2V5", False, ["LDO", "2.5V", "SMD"]),
        ("ams1117-3.3", "AMS1117-3.3", "+3.3 V 1 A LDO linear regulator (SOT-223)", "OM_REG_POS_3V3", False, ["LDO", "3.3V", "SMD"]),
        ("ams1117-5.0", "AMS1117-5.0", "+5.0 V 1 A LDO linear regulator (SOT-223)", "OM_REG_POS_5V", False, ["LDO", "5V", "SMD"]),
        ("ams1117-adj", "AMS1117-ADJ", "Adjustable 1 A LDO linear regulator (SOT-223)", "OM_REG_ADJ_POS", False, ["LDO", "adjustable", "SMD"]),
        ("mcp1700-33", "MCP1700-3302E", "+3.3 V 250 mA ultra-low-Iq LDO regulator", "OM_REG_POS_3V3", False, ["LDO", "3.3V", "low-Iq"]),
        ("mcp1700-50", "MCP1700-5002E", "+5.0 V 250 mA ultra-low-Iq LDO regulator", "OM_REG_POS_5V", False, ["LDO", "5V", "low-Iq"]),
        ("ap2112k-3.3", "AP2112K-3.3", "+3.3 V 600 mA CMOS LDO regulator (SOT-23-5)", "OM_REG_POS_3V3", False, ["LDO", "3.3V", "600mA"]),
        ("lp2950-3.3", "LP2950-3.3", "+3.3 V 100 mA micropower LDO regulator (TO-92)", "OM_REG_POS_3V3", False, ["LDO", "3.3V", "TO-92"]),
        ("ld1117v33", "LD1117V33", "+3.3 V 800 mA LDO linear regulator (TO-220)", "OM_REG_POS_3V3", False, ["LDO", "3.3V", "TO-220"]),
        ("lm2940-5.0", "LM2940CT-5.0", "+5.0 V 1 A automotive low-dropout regulator", "OM_REG_POS_5V", False, ["LDO", "5V", "automotive"]),
        ("tl431", "TL431", "2.495 V programmable precision shunt reference", "OM_TL431", False, ["reference", "shunt", "TL431"]),
    ]
    for pid, name, desc, entry, is_def, tags in lin_regs:
        pins_ov = None
        if pid in ("lm317", "lm337", "ams1117-adj"):
            pins_ov = [("1", "in", "power"), ("2", "adj", "input"), ("3", "out", "power")]
        elif pid == "tl431":
            pins_ov = [("1", "k", "passive"), ("2", "ref", "input"), ("3", "a", "passive")]
        add(
            folder="power", part_id=pid, name=name, category="Voltage Regulators",
            description=f"{desc}. Behavioural SPICE macromodel.",
            tags=["regulator", "linear", "power", "behavioural-model", *tags], prefix="U",
            symbol="Regulator-Omnia-3Pin", default=is_def, sim_kind="subckt",
            model_file="models/power/regulators.lib", entry=entry,
            pins_override=pins_ov,
        )

    # =========================================================================
    # 12. SWITCHING REGULATORS (15 parts)
    # =========================================================================
    switchers = [
        ("lm2596-5.0", "LM2596-5.0", "5 V 3 A 150 kHz step-down buck converter", "OM_BUCK_5V", True, ["buck", "5V", "3A"]),
        ("lm2596-3.3", "LM2596-3.3", "3.3 V 3 A 150 kHz step-down buck converter", "OM_BUCK_3V3", False, ["buck", "3.3V", "3A"]),
        ("lm2596-12", "LM2596-12", "12 V 3 A 150 kHz step-down buck converter", "OM_BUCK_12V", False, ["buck", "12V", "3A"]),
        ("lm2596-adj", "LM2596-ADJ", "Adjustable 3 A 150 kHz step-down buck converter", "OM_BUCK_ADJ", False, ["buck", "adjustable", "3A"]),
        ("lm2576-5.0", "LM2576-5.0", "5 V 3 A 52 kHz step-down buck converter", "OM_BUCK_5V", False, ["buck", "5V", "3A"]),
        ("lm2576-adj", "LM2576-ADJ", "Adjustable 3 A 52 kHz step-down buck converter", "OM_BUCK_ADJ", False, ["buck", "adjustable"]),
        ("lm2675-5.0", "LM2675-5.0", "5 V 1 A 260 kHz step-down buck converter", "OM_BUCK_5V", False, ["buck", "5V", "1A"]),
        ("mc34063", "MC34063A", "1.5 A universal buck/boost/inverting DC-DC controller", "OM_BUCK_ADJ", False, ["buck", "boost", "dcdc"]),
        ("mt3608", "MT3608", "2 A 1.2 MHz step-up boost converter (SOT-23-6)", "OM_BOOST_ADJ", False, ["boost", "step-up", "2A"]),
        ("mp1584", "MP1584EN", "3 A 1.5 MHz compact step-down buck converter", "OM_BUCK_ADJ", False, ["buck", "3A", "SMD"]),
        ("xl6009", "XL6009", "4 A 400 kHz step-up boost converter", "OM_BOOST_ADJ", False, ["boost", "4A"]),
        ("xl4015", "XL4015", "5 A 180 kHz high-current step-down buck converter", "OM_BUCK_ADJ", False, ["buck", "5A"]),
        ("tps5430", "TPS5430", "3 A 5.5-36 V wide-input step-down buck converter", "OM_BUCK_ADJ", False, ["buck", "36V", "3A"]),
        ("tps63020", "TPS63020", "High-efficiency single-inductor buck-boost converter", "OM_BUCK_3V3", False, ["buck-boost", "3.3V"]),
        ("ltc3440", "LTC3440", "600 mA synchronous buck-boost DC-DC converter", "OM_BUCK_3V3", False, ["buck-boost", "low-power"]),
    ]
    for pid, name, desc, entry, is_def, tags in switchers:
        add(
            folder="power", part_id=pid, name=name, category="Switching Regulators",
            description=f"{desc}. Averaged behavioural SPICE model.",
            tags=["smps", "dcdc", "regulator", "power", "behavioural-model", *tags], prefix="U",
            symbol="IC-Omnia-Switcher", default=is_def, sim_kind="subckt",
            model_file="models/power/regulators.lib", entry=entry,
        )

    # =========================================================================
    # 13. TIMERS & OSCILLATORS (10 parts)
    # =========================================================================
    timers = [
        ("ne555", "NE555", "Classic precision bipolar 555 timer IC (DIP-8)", "OM_TIMER_555", True, ["555", "timer", "oscillator", "astable", "monostable"]),
        ("lm555", "LM555", "General-purpose bipolar 555 timer IC", "OM_TIMER_555", False, ["555", "timer", "oscillator"]),
        ("tlc555", "TLC555", "Low-power LinCMOS 555 timer IC (2-15 V)", "OM_TIMER_555", False, ["555", "cmos", "low-power"]),
        ("lmc555", "LMC555", "1.5 V ultra-low-power CMOS 555 timer IC", "OM_TIMER_555", False, ["555", "cmos", "low-voltage"]),
        ("icm7555", "ICM7555", "General-purpose CMOS 555 timer IC", "OM_TIMER_555", False, ["555", "cmos"]),
        ("sa555", "SA555", "Industrial-temperature precision 555 timer IC", "OM_TIMER_555", False, ["555", "industrial"]),
        ("se555", "SE555", "Extended-temperature precision 555 timer IC", "OM_TIMER_555", False, ["555", "precision"]),
        ("ne556", "NE556", "Dual precision 555 timer IC (single channel view)", "OM_TIMER_555", False, ["555", "556", "dual-timer"]),
        ("cd4047", "CD4047", "CMOS low-power monostable/astable multivibrator", None, False, ["oscillator", "multivibrator", "4000-series"]),
        ("cd4060", "CD4060", "14-stage binary ripple counter and oscillator", None, False, ["oscillator", "counter", "4000-series"]),
    ]
    for pid, name, desc, entry, is_def, tags in timers:
        if entry:
            add(
                folder="analog", part_id=pid, name=name, category="Timers & Oscillators",
                description=f"{desc}. Behavioural SPICE 555 macromodel.",
                tags=["timer", "analog", "behavioural-model", *tags], prefix="U",
                symbol="IC-Omnia-Timer555", default=is_def, sim_kind="subckt",
                model_file="models/logic/gates-timers.lib", entry=entry,
                sim_pins=["1", "2", "3", "4", "5", "6", "7", "8"],
            )
        else:
            add(
                folder="analog", part_id=pid, name=name, category="Timers & Oscillators",
                description=f"{desc}. Schematic-only symbol and pinout.",
                tags=["timer", "schematic-only", *tags], prefix="U",
                symbol="IC-Omnia-Digital", sim_kind="none",
            )

    # =========================================================================
    # 14. LOGIC GATES (38 parts — ALL behavioural SPICE!)
    # =========================================================================
    gates = [
        # 74HC (5 V CMOS)
        ("74hc00", "74HC00", "Quad 2-input NAND gate (5 V CMOS)", "IC-COM-Logic-NAND", "OM_GATE_NAND_5V", True, ["74HC", "NAND", "cmos"]),
        ("74hc02", "74HC02", "Quad 2-input NOR gate (5 V CMOS)", "IC-COM-Logic-NOR", "OM_GATE_NOR_5V", True, ["74HC", "NOR", "cmos"]),
        ("74hc04", "74HC04", "Hex inverter gate (5 V CMOS)", "IC-COM-Logic-Inverter", "OM_GATE_INV_5V", True, ["74HC", "NOT", "inverter"]),
        ("74hc08", "74HC08", "Quad 2-input AND gate (5 V CMOS)", "IC-COM-Logic-AND", "OM_GATE_AND_5V", True, ["74HC", "AND", "cmos"]),
        ("74hc14", "74HC14", "Hex Schmitt-trigger inverter (5 V CMOS)", "IC-COM-Schmitt-Inverted", "OM_GATE_SCHMITT_INV_5V", True, ["74HC", "schmitt", "inverter"]),
        ("74hc32", "74HC32", "Quad 2-input OR gate (5 V CMOS)", "IC-COM-Logic-OR", "OM_GATE_OR_5V", True, ["74HC", "OR", "cmos"]),
        ("74hc86", "74HC86", "Quad 2-input XOR gate (5 V CMOS)", "IC-COM-Logic-XOR", "OM_GATE_XOR_5V", True, ["74HC", "XOR", "cmos"]),
        ("74hc266", "74HC266", "Quad 2-input XNOR gate (5 V CMOS)", "IC-COM-Logic-XNOR", "OM_GATE_XNOR_5V", True, ["74HC", "XNOR", "cmos"]),
        ("74hc34", "74HC34", "Hex non-inverting buffer gate (5 V CMOS)", "IC-COM-Logic-Buffer", "OM_GATE_BUF_5V", True, ["74HC", "buffer"]),
        # 74HCT (TTL-compatible CMOS)
        ("74hct00", "74HCT00", "Quad 2-input NAND gate (TTL-input CMOS)", "IC-COM-Logic-NAND", "OM_GATE_NAND_5V", False, ["74HCT", "NAND"]),
        ("74hct02", "74HCT02", "Quad 2-input NOR gate (TTL-input CMOS)", "IC-COM-Logic-NOR", "OM_GATE_NOR_5V", False, ["74HCT", "NOR"]),
        ("74hct04", "74HCT04", "Hex inverter gate (TTL-input CMOS)", "IC-COM-Logic-Inverter", "OM_GATE_INV_5V", False, ["74HCT", "NOT"]),
        ("74hct08", "74HCT08", "Quad 2-input AND gate (TTL-input CMOS)", "IC-COM-Logic-AND", "OM_GATE_AND_5V", False, ["74HCT", "AND"]),
        ("74hct14", "74HCT14", "Hex Schmitt-trigger inverter (TTL-input CMOS)", "IC-COM-Schmitt-Inverted", "OM_GATE_SCHMITT_INV_5V", False, ["74HCT", "schmitt"]),
        ("74hct32", "74HCT32", "Quad 2-input OR gate (TTL-input CMOS)", "IC-COM-Logic-OR", "OM_GATE_OR_5V", False, ["74HCT", "OR"]),
        ("74hct86", "74HCT86", "Quad 2-input XOR gate (TTL-input CMOS)", "IC-COM-Logic-XOR", "OM_GATE_XOR_5V", False, ["74HCT", "XOR"]),
        # 74LS (classic TTL)
        ("74ls00", "74LS00", "Quad 2-input NAND gate (Low-power Schottky TTL)", "IC-COM-Logic-NAND", "OM_GATE_NAND_5V", False, ["74LS", "TTL", "NAND"]),
        ("74ls02", "74LS02", "Quad 2-input NOR gate (Low-power Schottky TTL)", "IC-COM-Logic-NOR", "OM_GATE_NOR_5V", False, ["74LS", "TTL", "NOR"]),
        ("74ls04", "74LS04", "Hex inverter gate (Low-power Schottky TTL)", "IC-COM-Logic-Inverter", "OM_GATE_INV_5V", False, ["74LS", "TTL", "NOT"]),
        ("74ls08", "74LS08", "Quad 2-input AND gate (Low-power Schottky TTL)", "IC-COM-Logic-AND", "OM_GATE_AND_5V", False, ["74LS", "TTL", "AND"]),
        ("74ls14", "74LS14", "Hex Schmitt-trigger inverter (TTL)", "IC-COM-Schmitt-Inverted", "OM_GATE_SCHMITT_INV_5V", False, ["74LS", "TTL", "schmitt"]),
        ("74ls32", "74LS32", "Quad 2-input OR gate (Low-power Schottky TTL)", "IC-COM-Logic-OR", "OM_GATE_OR_5V", False, ["74LS", "TTL", "OR"]),
        ("74ls86", "74LS86", "Quad 2-input XOR gate (Low-power Schottky TTL)", "IC-COM-Logic-XOR", "OM_GATE_XOR_5V", False, ["74LS", "TTL", "XOR"]),
        # CD4000 series
        ("cd4001", "CD4001", "Quad 2-input NOR gate (CD4000 CMOS)", "IC-COM-Logic-NOR", "OM_GATE_NOR_5V", False, ["CD4000", "NOR"]),
        ("cd4011", "CD4011", "Quad 2-input NAND gate (CD4000 CMOS)", "IC-COM-Logic-NAND", "OM_GATE_NAND_5V", False, ["CD4000", "NAND"]),
        ("cd4069", "CD4069", "Hex unbuffered inverter (CD4000 CMOS)", "IC-COM-Logic-Inverter", "OM_GATE_INV_5V", False, ["CD4000", "NOT"]),
        ("cd4070", "CD4070", "Quad 2-input XOR gate (CD4000 CMOS)", "IC-COM-Logic-XOR", "OM_GATE_XOR_5V", False, ["CD4000", "XOR"]),
        ("cd4071", "CD4071", "Quad 2-input OR gate (CD4000 CMOS)", "IC-COM-Logic-OR", "OM_GATE_OR_5V", False, ["CD4000", "OR"]),
        ("cd4077", "CD4077", "Quad 2-input XNOR gate (CD4000 CMOS)", "IC-COM-Logic-XNOR", "OM_GATE_XNOR_5V", False, ["CD4000", "XNOR"]),
        ("cd4081", "CD4081", "Quad 2-input AND gate (CD4000 CMOS)", "IC-COM-Logic-AND", "OM_GATE_AND_5V", False, ["CD4000", "AND"]),
        ("cd4093", "CD4093", "Quad 2-input NAND Schmitt trigger (CD4000 CMOS)", "IC-COM-Logic-NAND", "OM_GATE_NAND_5V", False, ["CD4000", "schmitt", "NAND"]),
        ("cd40106", "CD40106", "Hex Schmitt-trigger inverter (CD4000 CMOS)", "IC-COM-Schmitt-Inverted", "OM_GATE_SCHMITT_INV_5V", False, ["CD4000", "schmitt", "oscillator"]),
        # 3.3 V single-gate LVC
        ("sn74lvc1g00", "SN74LVC1G00", "Single 2-input NAND gate (3.3 V LVC)", "IC-COM-Logic-NAND", "OM_GATE_NAND_3V3", False, ["LVC", "3.3V", "NAND"]),
        ("sn74lvc1g04", "SN74LVC1G04", "Single inverter gate (3.3 V LVC)", "IC-COM-Logic-Inverter", "OM_GATE_INV_3V3", False, ["LVC", "3.3V", "NOT"]),
        ("sn74lvc1g08", "SN74LVC1G08", "Single 2-input AND gate (3.3 V LVC)", "IC-COM-Logic-AND", "OM_GATE_AND_3V3", False, ["LVC", "3.3V", "AND"]),
        ("sn74lvc1g17", "SN74LVC1G17", "Single Schmitt-trigger buffer (3.3 V LVC)", "IC-COM-Logic-Buffer", "OM_GATE_BUF_3V3", False, ["LVC", "3.3V", "buffer"]),
        ("sn74lvc1g32", "SN74LVC1G32", "Single 2-input OR gate (3.3 V LVC)", "IC-COM-Logic-OR", "OM_GATE_OR_3V3", False, ["LVC", "3.3V", "OR"]),
        ("sn74lvc1g86", "SN74LVC1G86", "Single 2-input XOR gate (3.3 V LVC)", "IC-COM-Logic-XOR", "OM_GATE_XOR_3V3", False, ["LVC", "3.3V", "XOR"]),
    ]
    for pid, name, desc, sym, entry, is_def, tags in gates:
        add(
            folder="logic", part_id=pid, name=name, category="Logic Gates",
            description=f"{desc}. Behavioural SPICE gate model.",
            tags=["logic", "gate", "digital", "behavioural-model", *tags], prefix="U",
            symbol=sym, default=is_def, sim_kind="subckt",
            model_file="models/logic/gates-timers.lib", entry=entry,
        )

    # =========================================================================
    # 15. DIGITAL LOGIC ICs (35 parts: 12 behavioural flip-flops/buffers + 23 schematic-only ICs)
    # =========================================================================
    for pid, name, desc, sym, entry, is_def, tags in [
        ("74hc74", "74HC74", "Dual D-type positive-edge flip-flop (5 V CMOS)", "IC-COM-FlipFlop-ClockedD", "OM_DFF_5V", True, ["flip-flop", "D-FF", "74HC"]),
        ("74hct74", "74HCT74", "Dual D-type flip-flop (TTL-compatible CMOS)", "IC-COM-FlipFlop-ClockedD", "OM_DFF_5V", False, ["flip-flop", "D-FF", "74HCT"]),
        ("74ls74", "74LS74", "Dual D-type positive-edge flip-flop (TTL)", "IC-COM-FlipFlop-ClockedD", "OM_DFF_5V", False, ["flip-flop", "D-FF", "74LS"]),
        ("cd4013", "CD4013", "Dual D-type flip-flop with set/reset (CD4000)", "IC-COM-FlipFlop-ClockedD", "OM_DFF_5V", False, ["flip-flop", "D-FF", "CD4000"]),
        ("74hc73", "74HC73", "Dual J-K flip-flop with reset (5 V CMOS)", "IC-COM-FlipFlop-ClockedD", "OM_DFF_5V", False, ["flip-flop", "JK-FF", "74HC"]),
        ("74hc109", "74HC109", "Dual J-K-bar edge-triggered flip-flop", "IC-COM-FlipFlop-ClockedD", "OM_DFF_5V", False, ["flip-flop", "74HC"]),
        ("74hc112", "74HC112", "Dual negative-edge J-K flip-flop", "IC-COM-FlipFlop-ClockedD", "OM_DFF_5V", False, ["flip-flop", "74HC"]),
        ("74hc125", "74HC125", "Quad bus buffer with active-low 3-state outputs", "IC-COM-Logic-Buffer", "OM_GATE_BUF_5V", False, ["buffer", "tri-state", "74HC"]),
        ("74hc126", "74HC126", "Quad bus buffer with active-high 3-state outputs", "IC-COM-Logic-Buffer", "OM_GATE_BUF_5V", False, ["buffer", "tri-state", "74HC"]),
        ("74hc244", "74HC244", "Octal 3-state buffer/line driver (single lane view)", "IC-COM-Logic-Buffer", "OM_GATE_BUF_5V", False, ["buffer", "bus-driver", "74HC"]),
        ("74hc245", "74HC245", "Octal bidirectional bus transceiver (single lane view)", "IC-COM-Logic-Buffer", "OM_GATE_BUF_5V", False, ["transceiver", "bus", "74HC"]),
        ("sn74lvc1g125", "SN74LVC1G125", "Single 3.3 V bus buffer gate", "IC-COM-Logic-Buffer", "OM_GATE_BUF_3V3", False, ["buffer", "3.3V", "LVC"]),
    ]:
        add(
            folder="logic", part_id=pid, name=name, category="Digital ICs",
            description=f"{desc}. Behavioural SPICE model.",
            tags=["digital", "ic", "behavioural-model", *tags], prefix="U",
            symbol=sym, default=is_def, sim_kind="subckt",
            model_file="models/logic/gates-timers.lib", entry=entry,
        )

    digital_schem = [
        ("74hc595", "74HC595", "8-bit serial-in parallel-out shift register with latch", True, ["shift-register", "SIPO", "SPI"]),
        ("74hc164", "74HC164", "8-bit serial-in parallel-out shift register", False, ["shift-register", "SIPO"]),
        ("74hc165", "74HC165", "8-bit parallel-in serial-out shift register", False, ["shift-register", "PISO"]),
        ("74hc138", "74HC138", "3-to-8 line decoder / demultiplexer", False, ["decoder", "demux"]),
        ("74hc139", "74HC139", "Dual 2-to-4 line decoder / demultiplexer", False, ["decoder", "demux"]),
        ("74hc151", "74HC151", "8-input digital multiplexer", False, ["mux", "multiplexer"]),
        ("74hc153", "74HC153", "Dual 4-input digital multiplexer", False, ["mux", "multiplexer"]),
        ("74hc157", "74HC157", "Quad 2-input digital multiplexer", False, ["mux", "multiplexer"]),
        ("74hc161", "74HC161", "4-bit synchronous binary counter with async reset", False, ["counter", "binary"]),
        ("74hc163", "74HC163", "4-bit synchronous binary counter with sync reset", False, ["counter", "binary"]),
        ("74hc193", "74HC193", "4-bit synchronous up/down binary counter", False, ["counter", "up-down"]),
        ("74hc373", "74HC373", "Octal transparent D-type latch (3-state)", False, ["latch", "octal"]),
        ("74hc374", "74HC374", "Octal edge-triggered D-type flip-flop (3-state)", False, ["register", "octal"]),
        ("74hc573", "74HC573", "Octal flow-through D-type transparent latch", False, ["latch", "octal"]),
        ("74hc574", "74HC574", "Octal flow-through D-type flip-flop", False, ["register", "octal"]),
        ("74hc4040", "74HC4040", "12-stage binary ripple counter", False, ["counter", "divider"]),
        ("74hc4051", "74HC4051", "8-channel analog multiplexer / demultiplexer", False, ["analog-mux", "switch"]),
        ("74hc4052", "74HC4052", "Dual 4-channel analog multiplexer / demultiplexer", False, ["analog-mux", "switch"]),
        ("74hc4053", "74HC4053", "Triple 2-channel analog multiplexer / demultiplexer", False, ["analog-mux", "switch"]),
        ("74hc4066", "74HC4066", "Quad bilateral analog switch IC", False, ["analog-switch"]),
        ("cd4017", "CD4017", "Decade counter with 10 decoded outputs (CD4000)", False, ["counter", "decade", "CD4000"]),
        ("cd4020", "CD4020", "14-stage binary ripple counter (CD4000)", False, ["counter", "CD4000"]),
        ("cd4040", "CD4040", "12-stage binary ripple counter (CD4000)", False, ["counter", "CD4000"]),
    ]
    for pid, name, desc, is_def, tags in digital_schem:
        add(
            folder="logic", part_id=pid, name=name, category="Digital ICs",
            description=f"{desc}. Schematic-only symbol and pinout.",
            tags=["digital", "ic", "schematic-only", *tags], prefix="U",
            symbol="IC-Omnia-Digital", default=is_def, sim_kind="none",
        )

    # =========================================================================
    # 16. OPTOCOUPLERS (12 parts)
    # =========================================================================
    optos = [
        ("pc817", "PC817", "General-purpose 4-pin phototransistor optocoupler (CTR ~130%)", "OM_OPTO_CTR130", ["PC817", "isolation"]),
        ("pc817a", "PC817A", "Phototransistor optocoupler, rank A (CTR 80-160%)", "OM_OPTO_CTR130", ["PC817", "rank-A"]),
        ("pc817b", "PC817B", "Phototransistor optocoupler, rank B (CTR 130-260%)", "OM_OPTO_CTR130", ["PC817", "rank-B"]),
        ("pc817c", "PC817C", "Phototransistor optocoupler, rank C (CTR 200-400%)", "OM_OPTO_CTR250", ["PC817", "rank-C"]),
        ("pc817d", "PC817D", "Phototransistor optocoupler, rank D (CTR 300-600%)", "OM_OPTO_CTR400", ["PC817", "rank-D"]),
        ("4n25", "4N25", "Classic phototransistor optocoupler (CTR ~50%)", "OM_OPTO_CTR50", ["4N25", "isolation"]),
        ("4n26", "4N26", "General-purpose phototransistor optocoupler (CTR ~50%)", "OM_OPTO_CTR50", ["4N26", "isolation"]),
        ("4n35", "4N35", "High-CTR phototransistor optocoupler (CTR ~130%)", "OM_OPTO_CTR130", ["4N35", "isolation"]),
        ("4n36", "4N36", "Phototransistor optocoupler (CTR ~130%)", "OM_OPTO_CTR130", ["4N36", "isolation"]),
        ("ltv-817", "LTV-817", "4-pin DIP/SMD phototransistor optocoupler", "OM_OPTO_CTR130", ["LTV-817", "isolation"]),
        ("tlp521", "TLP521", "4-pin phototransistor optocoupler", "OM_OPTO_CTR130", ["TLP521", "isolation"]),
        ("el817", "EL817", "High-isolation 4-pin phototransistor optocoupler", "OM_OPTO_CTR250", ["EL817", "isolation"]),
    ]
    for pid, name, desc, entry, tags in optos:
        add(
            folder="optoelectronics", part_id=pid, name=name, category="Optocouplers",
            description=f"{desc}. Behavioural SPICE macromodel.",
            tags=["optocoupler", "optoisolator", "behavioural-model", *tags], prefix="U",
            symbol="Optocoupler-Omnia-NPN", sim_kind="subckt",
            model_file="models/optoelectronics/opto-families.lib", entry=entry,
            sim_pins=["1", "2", "3", "4"],
        )

    # =========================================================================
    # 17. SENSORS (22 parts)
    # =========================================================================
    sensors_2pin = [
        ("ntc-10k-b3950", "NTC 10k B3950", "10 kOhm @ 25 C NTC thermistor (B=3950 K)", "Resistor-IEEE-Thermistor", "OM_NTC_10K", True, ["thermistor", "temperature", "NTC"]),
        ("ntc-10k-b3435", "NTC 10k B3435", "10 kOhm @ 25 C NTC thermistor (B=3435 K)", "Resistor-IEEE-Thermistor", "OM_NTC_10K", False, ["thermistor", "temperature", "NTC"]),
        ("ntc-100k-b3950", "NTC 100k B3950", "100 kOhm @ 25 C 3D-printer/hotend NTC thermistor", "Resistor-IEEE-Thermistor", "OM_NTC_100K", False, ["thermistor", "temperature", "100k"]),
        ("ntc-4k7", "NTC 4.7k", "4.7 kOhm @ 25 C NTC thermistor", "Resistor-IEEE-Thermistor", "OM_NTC_4K7", False, ["thermistor", "temperature", "NTC"]),
        ("ptc-1k", "PTC 1k", "1 kOhm @ 25 C PTC temperature-sensing thermistor", "Resistor-IEEE-Thermistor", "OM_PTC_1K", False, ["thermistor", "temperature", "PTC"]),
        ("pt100-rtd", "PT100 RTD", "Platinum 100 Ohm @ 0 C RTD temperature sensor (109.7 Ohm @ 25 C)", "Resistor-IEEE-Thermistor", "OM_RTD_PT100", False, ["RTD", "PT100", "temperature"]),
        ("pt1000-rtd", "PT1000 RTD", "Platinum 1000 Ohm @ 0 C RTD temperature sensor", "Resistor-IEEE-Thermistor", "OM_RTD_PT1000", False, ["RTD", "PT1000", "temperature"]),
        ("ldr-gl5528", "GL5528 LDR", "CdS photoresistor / light-dependent resistor (~10 kOhm ambient)", "Resistor-IEEE-Photoresistor", "OM_LDR_10K", True, ["ldr", "photoresistor", "light"]),
        ("ldr-gl5516", "GL5516 LDR", "CdS photoresistor (~10 kOhm ambient)", "Resistor-IEEE-Photoresistor", "OM_LDR_10K", False, ["ldr", "photoresistor", "light"]),
        ("ldr-gl5539", "GL5539 LDR", "High-dark-resistance CdS photoresistor (~50 kOhm ambient)", "Resistor-IEEE-Photoresistor", "OM_LDR_50K", False, ["ldr", "photoresistor", "light"]),
    ]
    for pid, name, desc, sym, entry, is_def, tags in sensors_2pin:
        add(
            folder="sensors", part_id=pid, name=name, category="Sensors",
            description=f"{desc}. Nominal 25 C / ambient SPICE model.",
            tags=["sensor", "behavioural-model", *tags], prefix="RT" if "Thermistor" in sym else "R",
            symbol=sym, default=is_def, sim_kind="subckt",
            model_file="models/sensors/sensor-families.lib", entry=entry,
        )
    # Photodiodes & phototransistors
    for pid, name, desc, sym, mfile, entry, is_def, tags in [
        ("bpw34", "BPW34", "Silicon PIN photodiode (430-1100 nm)", "Diode-COM-Photodiode", "models/diodes/leds-opto.lib", "OM_PHOTODIODE", True, ["photodiode", "light", "opto"]),
        ("bpw41n", "BPW41N", "Daylight-filtered IR silicon PIN photodiode", "Diode-COM-Photodiode", "models/diodes/leds-opto.lib", "OM_PHOTODIODE", False, ["photodiode", "IR"]),
        ("sfh203", "SFH203", "Fast 5 ns silicon PIN photodiode", "Diode-COM-Photodiode", "models/diodes/leds-opto.lib", "OM_PHOTODIODE", False, ["photodiode", "fast"]),
        ("temt6000", "TEMT6000", "Ambient light NPN phototransistor sensor", "Transistor-COM-Phototransitor", "models/transistors/bjt-families.lib", "OM_PHOTOTRANS", True, ["phototransistor", "light"]),
        ("bpw77nb", "BPW77NB", "High-sensitivity silicon NPN phototransistor", "Transistor-COM-Phototransitor", "models/transistors/bjt-families.lib", "OM_PHOTOTRANS", False, ["phototransistor", "light"]),
    ]:
        add(
            folder="sensors", part_id=pid, name=name, category="Sensors",
            description=f"{desc}. Behavioural SPICE model.",
            tags=["sensor", "behavioural-model", *tags], prefix="D" if "Diode" in sym else "Q",
            symbol=sym, default=is_def, sim_kind="subckt",
            model_file=mfile, entry=entry,
        )
    # 3-pin active sensors
    for pid, name, desc, entry, is_def, tags in [
        ("lm35", "LM35DZ", "Precision centigrade temperature sensor (10 mV/C, 250 mV @ 25 C)", "OM_SENS_LM35", True, ["temperature", "analog", "LM35"]),
        ("tmp36", "TMP36", "Low-voltage analog temperature sensor (750 mV @ 25 C)", "OM_SENS_TMP36", False, ["temperature", "analog", "TMP36"]),
        ("mcp9700", "MCP9700A", "Low-power linear active thermistor IC (750 mV @ 25 C)", "OM_SENS_TMP36", False, ["temperature", "analog"]),
        ("acs712-05b", "ACS712-05B", "+/-5 A Hall-effect linear current sensor (Vcc/2 zero)", "OM_SENS_HALF_VCC", False, ["current", "hall", "ACS712"]),
        ("acs712-20a", "ACS712-20A", "+/-20 A Hall-effect linear current sensor", "OM_SENS_HALF_VCC", False, ["current", "hall", "ACS712"]),
        ("ss49e", "SS49E", "Linear ratiometric Hall-effect magnetic sensor", "OM_SENS_HALF_VCC", False, ["hall", "magnetic", "analog"]),
        ("a3144", "A3144", "Unipolar Hall-effect magnetic switch sensor", "OM_SENS_HALL_DIG", False, ["hall", "magnetic", "switch"]),
    ]:
        add(
            folder="sensors", part_id=pid, name=name, category="Sensors",
            description=f"{desc}. Nominal operating-point behavioural SPICE model.",
            tags=["sensor", "behavioural-model", *tags], prefix="U",
            symbol="Sensor-Omnia-3Pin", default=is_def, sim_kind="subckt",
            model_file="models/sensors/sensor-families.lib", entry=entry,
        )

    # =========================================================================
    # 18. SWITCHES & RELAYS (16 parts)
    # =========================================================================
    switches_relays = [
        ("sw-spst-closed", "SPST Switch (Closed)", "Single-pole single-throw toggle switch, closed state (20 mOhm)", "Switch-COM-SPST", "OM_SW_SPST_CLOSED", True, "SW", ["switch", "spst", "toggle"]),
        ("sw-spst-open", "SPST Switch (Open)", "Single-pole single-throw toggle switch, open state", "Switch-COM-SPST", "OM_SW_SPST_OPEN", False, "SW", ["switch", "spst", "toggle"]),
        ("sw-dip-1", "DIP Switch 1-Pos", "Single-position PCB DIP configuration switch (closed)", "Switch-COM-SPST", "OM_SW_SPST_CLOSED", False, "SW", ["switch", "dip"]),
        ("sw-reed", "Magnetic Reed Switch", "Normally-open magnetic reed switch (open state)", "Switch-COM-SPST", "OM_SW_SPST_OPEN", False, "SW", ["switch", "reed", "magnetic"]),
        ("sw-spdt-a", "SPDT Switch (Pos A)", "Single-pole double-throw switch selecting NO contact", "Switch-COM-SPDT", "OM_SW_SPDT_A", True, "SW", ["switch", "spdt", "toggle"]),
        ("sw-spdt-b", "SPDT Switch (Pos B)", "Single-pole double-throw switch selecting NC contact", "Switch-COM-SPDT", "OM_SW_SPDT_B", False, "SW", ["switch", "spdt", "toggle"]),
        ("sw-slide-spdt", "Slide Switch SPDT", "Miniature PCB SPDT slide switch (Pos A)", "Switch-COM-SPDT", "OM_SW_SPDT_A", False, "SW", ["switch", "spdt", "slide"]),
        ("sw-tact-no", "Tactile Pushbutton (NO)", "6x6 mm momentary normally-open tactile pushbutton", "Switch-COM-Pushbutton-NO", "OM_SW_SPST_OPEN", True, "SW", ["pushbutton", "tactile", "momentary"]),
        ("sw-tact-pressed", "Tactile Pushbutton (Pressed)", "6x6 mm momentary tactile pushbutton (actuated/closed)", "Switch-COM-Pushbutton-NO", "OM_SW_SPST_CLOSED", False, "SW", ["pushbutton", "tactile", "closed"]),
        ("sw-tact-nc", "Pushbutton (NC)", "Momentary normally-closed pushbutton switch", "Switch-COM-Pushbutton-NO", "OM_SW_SPST_CLOSED", False, "SW", ["pushbutton", "nc"]),
        ("relay-spst-5v", "Relay SPST-NO 5V", "5 V coil SPST-NO electromechanical relay (70 Ohm coil)", "Relay-IEEE-SPST-NO", "OM_RELAY_SPST_5V", True, "K", ["relay", "5V", "spst"]),
        ("relay-spst-12v", "Relay SPST-NO 12V", "12 V coil SPST-NO electromechanical relay (400 Ohm coil)", "Relay-IEEE-SPST-NO", "OM_RELAY_SPST_12V", False, "K", ["relay", "12V", "spst"]),
        ("srd-05vdc-sl-c", "SRD-05VDC-SL-C", "5 V coil 10 A SPDT sugar-cube relay", "Relay-IEEE-SPDT", "OM_RELAY_SPDT_5V", True, "K", ["relay", "5V", "spdt", "10A"]),
        ("srd-12vdc-sl-c", "SRD-12VDC-SL-C", "12 V coil 10 A SPDT sugar-cube relay", "Relay-IEEE-SPDT", "OM_RELAY_SPDT_12V", False, "K", ["relay", "12V", "spdt", "10A"]),
        ("g5le-1-5v", "G5LE-1-5V", "5 V coil 10 A SPDT power PCB relay", "Relay-IEEE-SPDT", "OM_RELAY_SPDT_5V", False, "K", ["relay", "5V", "spdt"]),
        ("g2r-1-24v", "G2R-1-24V", "24 V coil 10 A SPDT industrial relay", "Relay-IEEE-SPDT", "OM_RELAY_SPDT_24V", False, "K", ["relay", "24V", "spdt"]),
    ]
    for pid, name, desc, sym, entry, is_def, pfx, tags in switches_relays:
        cat = "Relays" if pfx == "K" else "Switches"
        add(
            folder="electromech", part_id=pid, name=name, category=cat,
            description=f"{desc}. Behavioural SPICE model.",
            tags=["electromechanical", "behavioural-model", *tags], prefix=pfx,
            symbol=sym, default=is_def, sim_kind="subckt",
            model_file="models/electromech/switches-relays-magnetics.lib", entry=entry,
        )

    # =========================================================================
    # 19. TRANSFORMERS & MAGNETICS (12 parts)
    # =========================================================================
    xfmrs = [
        ("xfmr-1-1", "Transformer 1:1 Isolation", "1:1 audio/signal isolation coupled-inductor transformer", "Transformer-COM-Standard", "OM_XFMR_1_1", True, ["transformer", "isolation", "1:1"]),
        ("xfmr-2-1", "Transformer 2:1 Step-Down", "2:1 step-down coupled-inductor transformer", "Transformer-COM-Standard", "OM_XFMR_2_1", False, ["transformer", "step-down", "2:1"]),
        ("xfmr-4-1", "Transformer 4:1 Step-Down", "4:1 step-down coupled-inductor transformer", "Transformer-COM-Standard", "OM_XFMR_4_1", False, ["transformer", "step-down", "4:1"]),
        ("xfmr-10-1", "Transformer 10:1 (120V/12V)", "10:1 mains step-down transformer (120 V to 12 V)", "Transformer-COM-Standard", "OM_XFMR_10_1", False, ["transformer", "mains", "10:1"]),
        ("xfmr-19-1", "Transformer 19:1 (230V/12V)", "19:1 mains step-down transformer (230 V to 12 V)", "Transformer-COM-Standard", "OM_XFMR_19_1", False, ["transformer", "mains", "230V"]),
        ("xfmr-1-2", "Transformer 1:2 Step-Up", "1:2 step-up coupled-inductor transformer", "Transformer-COM-Standard", "OM_XFMR_1_2", False, ["transformer", "step-up", "1:2"]),
        ("xfmr-audio-600", "Audio Transformer 600:600", "1:1 600 Ohm line-level audio isolation transformer", "Transformer-COM-Standard", "OM_XFMR_1_1", False, ["transformer", "audio"]),
        ("xfmr-ct-10-1", "Center-Tap Transformer 10:1", "10:1 center-tapped secondary transformer (120 V to 6-0-6 V)", "Transformer-COM-Center", "OM_XFMR_CT_10_1", True, ["transformer", "center-tap", "10:1"]),
        ("xfmr-ct-20-1", "Center-Tap Transformer 20:1", "20:1 center-tapped secondary transformer (230 V to 6-0-6 V)", "Transformer-COM-Center", "OM_XFMR_CT_20_1", False, ["transformer", "center-tap", "20:1"]),
        ("ferrite-120r", "Ferrite Bead 120R @ 100MHz", "SMD EMI suppression ferrite bead (120 Ohm @ 100 MHz)", "Inductor-COM-Ferrite-Bead", "OM_FERRITE_120R", True, ["ferrite", "emi", "bead"]),
        ("ferrite-600r", "Ferrite Bead 600R @ 100MHz", "SMD EMI suppression ferrite bead (600 Ohm @ 100 MHz)", "Inductor-COM-Ferrite-Bead", "OM_FERRITE_600R", False, ["ferrite", "emi", "bead"]),
        ("ferrite-1k", "Ferrite Bead 1k @ 100MHz", "High-impedance EMI ferrite bead (1 kOhm @ 100 MHz)", "Inductor-COM-Ferrite-Bead", "OM_FERRITE_1K", False, ["ferrite", "emi", "bead"]),
    ]
    for pid, name, desc, sym, entry, is_def, tags in xfmrs:
        pfx = "FB" if "Ferrite" in sym else "T"
        add(
            folder="electromech", part_id=pid, name=name, category="Magnetics",
            description=f"{desc}. Behavioural coupled-L/RL SPICE model.",
            tags=["magnetics", "behavioural-model", *tags], prefix=pfx,
            symbol=sym, default=is_def, sim_kind="subckt",
            model_file="models/electromech/switches-relays-magnetics.lib", entry=entry,
        )

    # =========================================================================
    # 20. SPECIALISED PASSIVES (27 parts)
    # =========================================================================
    spec_passives = [
        ("cap-elec-10u", "Electrolytic 10uF 25V", "10 uF 25 V aluminum electrolytic capacitor (ESR 0.8 Ohm)", "Capacitor-IEEE-Polarized", "OM_CAP_10U_ESR", True, "C", ["capacitor", "electrolytic", "esr"]),
        ("cap-elec-47u", "Electrolytic 47uF 25V", "47 uF 25 V aluminum electrolytic capacitor (ESR 0.45 Ohm)", "Capacitor-IEEE-Polarized", "OM_CAP_47U_ESR", False, "C", ["capacitor", "electrolytic", "esr"]),
        ("cap-elec-100u", "Electrolytic 100uF 25V", "100 uF 25 V aluminum electrolytic capacitor (ESR 0.25 Ohm)", "Capacitor-IEEE-Polarized", "OM_CAP_100U_ESR", False, "C", ["capacitor", "electrolytic", "esr"]),
        ("cap-elec-220u", "Electrolytic 220uF 25V", "220 uF 25 V aluminum electrolytic capacitor (ESR 0.15 Ohm)", "Capacitor-IEEE-Polarized", "OM_CAP_220U_ESR", False, "C", ["capacitor", "electrolytic", "esr"]),
        ("cap-elec-470u", "Electrolytic 470uF 25V", "470 uF 25 V aluminum electrolytic capacitor (ESR 0.10 Ohm)", "Capacitor-IEEE-Polarized", "OM_CAP_470U_ESR", False, "C", ["capacitor", "electrolytic", "esr"]),
        ("cap-elec-1000u", "Electrolytic 1000uF 25V", "1000 uF 25 V bulk electrolytic capacitor (ESR 60 mOhm)", "Capacitor-IEEE-Polarized", "OM_CAP_1000U_ESR", False, "C", ["capacitor", "electrolytic", "bulk"]),
        ("cap-elec-2200u", "Electrolytic 2200uF 16V", "2200 uF 16 V bulk electrolytic capacitor (ESR 40 mOhm)", "Capacitor-IEEE-Polarized", "OM_CAP_2200U_ESR", False, "C", ["capacitor", "electrolytic", "bulk"]),
        ("cap-tant-10u", "Tantalum 10uF 16V", "10 uF 16 V solid tantalum capacitor (ESR 1.5 Ohm)", "Capacitor-IEEE-Polarized", "OM_CAP_TANT_10U", False, "C", ["capacitor", "tantalum", "esr"]),
        ("cap-super-1f", "Supercapacitor 1F 5.5V", "1 F 5.5 V EDLC backup supercapacitor (ESR 350 mOhm)", "Capacitor-IEEE-Polarized", "OM_SUPERCAP_1F", False, "C", ["capacitor", "supercapacitor", "backup"]),
        ("cap-mlcc-100n", "MLCC 100nF 50V X7R", "100 nF 50 V X7R decoupling MLCC capacitor (ESR 20 mOhm)", "Capacitor-IEC-NonPolarized", "OM_CAP_MLCC_100N", True, "C", ["capacitor", "mlcc", "decoupling"]),
        ("cap-mlcc-1u", "MLCC 1uF 25V X5R", "1 uF 25 V X5R ceramic MLCC capacitor (ESR 15 mOhm)", "Capacitor-IEC-NonPolarized", "OM_CAP_MLCC_1U", False, "C", ["capacitor", "mlcc", "ceramic"]),
        ("cap-mlcc-10u", "MLCC 10uF 16V X5R", "10 uF 16 V X5R ceramic MLCC capacitor (ESR 10 mOhm)", "Capacitor-IEC-NonPolarized", "OM_CAP_MLCC_10U", False, "C", ["capacitor", "mlcc", "ceramic"]),
        ("xtal-32k768", "Crystal 32.768 kHz", "32.768 kHz RTC watch quartz crystal (BVD model)", "Miscellaneous-COM-Crystal_Oscillator", "OM_XTAL_32K768", False, "Y", ["crystal", "rtc", "32.768kHz"]),
        ("xtal-4mhz", "Crystal 4 MHz", "4.000 MHz fundamental quartz crystal (BVD model)", "Miscellaneous-COM-Crystal_Oscillator", "OM_XTAL_4M", False, "Y", ["crystal", "4MHz"]),
        ("xtal-8mhz", "Crystal 8 MHz", "8.000 MHz fundamental quartz crystal (BVD model)", "Miscellaneous-COM-Crystal_Oscillator", "OM_XTAL_8M", False, "Y", ["crystal", "8MHz"]),
        ("xtal-12mhz", "Crystal 12 MHz", "12.000 MHz USB/MCU quartz crystal (BVD model)", "Miscellaneous-COM-Crystal_Oscillator", "OM_XTAL_12M", False, "Y", ["crystal", "12MHz"]),
        ("xtal-16mhz", "Crystal 16 MHz", "16.000 MHz MCU clock quartz crystal (BVD model)", "Miscellaneous-COM-Crystal_Oscillator", "OM_XTAL_16M", True, "Y", ["crystal", "16MHz"]),
        ("xtal-20mhz", "Crystal 20 MHz", "20.000 MHz fundamental quartz crystal (BVD model)", "Miscellaneous-COM-Crystal_Oscillator", "OM_XTAL_20M", False, "Y", ["crystal", "20MHz"]),
        ("xtal-25mhz", "Crystal 25 MHz", "25.000 MHz Ethernet/MCU quartz crystal (BVD model)", "Miscellaneous-COM-Crystal_Oscillator", "OM_XTAL_25M", False, "Y", ["crystal", "25MHz"]),
        ("fuse-250ma", "Fuse 250mA", "250 mA fast-blow glass/SMD fuse (intact resistance 0.8 Ohm)", "Fuse-IEC", "OM_FUSE_250MA", False, "F", ["fuse", "protection", "250mA"]),
        ("fuse-500ma", "Fuse 500mA", "500 mA fast-blow fuse (intact resistance 0.35 Ohm)", "Fuse-IEC", "OM_FUSE_500MA", False, "F", ["fuse", "protection", "500mA"]),
        ("fuse-1a", "Fuse 1A", "1 A fast-blow circuit protection fuse (0.15 Ohm)", "Fuse-IEC", "OM_FUSE_1A", True, "F", ["fuse", "protection", "1A"]),
        ("fuse-2a", "Fuse 2A", "2 A fast-blow circuit protection fuse (60 mOhm)", "Fuse-IEC", "OM_FUSE_2A", False, "F", ["fuse", "protection", "2A"]),
        ("fuse-5a", "Fuse 5A", "5 A power circuit protection fuse (20 mOhm)", "Fuse-IEC", "OM_FUSE_5A", False, "F", ["fuse", "protection", "5A"]),
        ("ptc-fuse-500ma", "Polyfuse 500mA PTC", "500 mA hold resettable PTC polyfuse (0.45 Ohm cold)", "Fuse-IEC", "OM_PTC_FUSE_500MA", False, "F", ["polyfuse", "ptc", "resettable"]),
        ("mov-07d220k", "MOV-07D220K Varistor", "22 V RMS metal-oxide surge varistor (clamping model)", "Resistor-IEEE-Varistor", "OM_VARISTOR_22V", False, "RV", ["varistor", "mov", "surge"]),
        ("mov-14d471k", "MOV-14D471K Varistor", "470 V AC mains surge protection varistor (clamping model)", "Resistor-IEEE-Varistor", "OM_VARISTOR_470V", True, "RV", ["varistor", "mov", "mains"]),
    ]
    for pid, name, desc, sym, entry, is_def, pfx, tags in spec_passives:
        add(
            folder="passives", part_id=pid, name=name, category="Passives",
            description=f"{desc}. Behavioural SPICE model.",
            tags=["passive", "behavioural-model", *tags], prefix=pfx,
            symbol=sym, default=is_def, sim_kind="subckt",
            model_file="models/passives/specialized-passives.lib", entry=entry,
        )

    # =========================================================================
    # 21. POWER & MOTOR DRIVERS (15 parts)
    # =========================================================================
    drivers = [
        ("l293d", "L293D", "Quadruple half-H motor driver (600 mA/ch, 4.5-36 V)", "OM_HBRIDGE_DRV", True, ["motor-driver", "h-bridge"]),
        ("l298n", "L298N", "Dual full-bridge 2 A DC/stepper motor driver", "OM_HBRIDGE_DRV", False, ["motor-driver", "h-bridge", "2A"]),
        ("drv8833", "DRV8833", "Dual low-voltage H-bridge motor driver (1.5 A/ch)", "OM_HBRIDGE_DRV", False, ["motor-driver", "h-bridge"]),
        ("tb6612fng", "TB6612FNG", "Dual MOSFET H-bridge motor driver (1.2 A/ch)", "OM_HBRIDGE_DRV", False, ["motor-driver", "mosfet"]),
        ("l9110s", "L9110S", "Compact 800 mA H-bridge DC motor driver", "OM_HBRIDGE_DRV", False, ["motor-driver", "h-bridge"]),
        ("uln2003a", "ULN2003A", "7-channel 500 mA Darlington low-side sink array", "OM_SINK_DRV", False, ["darlington", "relay-driver", "sink"]),
        ("uln2803a", "ULN2803A", "8-channel 500 mA Darlington low-side sink array", "OM_SINK_DRV", False, ["darlington", "relay-driver", "sink"]),
        ("tc4420", "TC4420", "6 A high-speed non-inverting MOSFET gate driver", "OM_GATE_DRV", False, ["gate-driver", "mosfet"]),
        ("tc4427", "TC4427", "Dual 1.5 A high-speed MOSFET gate driver", "OM_GATE_DRV", False, ["gate-driver", "mosfet"]),
        ("mcp1407", "MCP1407", "6 A high-speed power MOSFET driver", "OM_GATE_DRV", False, ["gate-driver", "mosfet"]),
        ("ir2110", "IR2110", "500 V high- and low-side half-bridge gate driver", "OM_GATE_DRV", False, ["gate-driver", "half-bridge"]),
        ("ir2104", "IR2104", "600 V half-bridge MOSFET/IGBT gate driver", "OM_GATE_DRV", False, ["gate-driver", "half-bridge"]),
        ("drv8825", "DRV8825", "Microstepping bipolar stepper motor driver (schematic-only)", None, False, ["stepper", "motor-driver"]),
        ("a4988", "A4988", "DMOS microstepping stepper motor driver (schematic-only)", None, False, ["stepper", "motor-driver"]),
        ("tps2051", "TPS2051B", "500 mA current-limited USB power distribution switch", None, False, ["power-switch", "usb"]),
    ]
    for pid, name, desc, entry, is_def, tags in drivers:
        if entry:
            add(
                folder="power", part_id=pid, name=name, category="Motor & Power Drivers",
                description=f"{desc}. Behavioural SPICE macromodel.",
                tags=["driver", "power", "behavioural-model", *tags], prefix="U",
                symbol="IC-Omnia-Driver", default=is_def, sim_kind="subckt",
                model_file="models/passives/specialized-passives.lib", entry=entry,
            )
        else:
            add(
                folder="power", part_id=pid, name=name, category="Motor & Power Drivers",
                description=f"{desc}. Schematic-only symbol and pinout.",
                tags=["driver", "power", "schematic-only", *tags], prefix="U",
                symbol="IC-Omnia-Driver", sim_kind="none",
            )

    # =========================================================================
    # 22. BATTERIES & ENERGY SOURCES (13 parts)
    # =========================================================================
    batteries = [
        ("batt-aa-1v5", "AA Alkaline 1.5V", "Single AA 1.5 V alkaline cell (Rint 150 mOhm)", "Source-COM-Battery-Single", "OM_BATT_AA", True, ["battery", "alkaline", "1.5V"]),
        ("batt-aaa-1v5", "AAA Alkaline 1.5V", "Single AAA 1.5 V alkaline cell (Rint 250 mOhm)", "Source-COM-Battery-Single", "OM_BATT_AAA", False, ["battery", "alkaline", "1.5V"]),
        ("batt-cr2032", "CR2032 3V Coin Cell", "3.0 V lithium coin cell (Rint 15 Ohm)", "Source-COM-Battery-Single", "OM_BATT_CR2032", False, ["battery", "coin-cell", "3V"]),
        ("batt-cr2025", "CR2025 3V Coin Cell", "3.0 V slim lithium coin cell (Rint 20 Ohm)", "Source-COM-Battery-Single", "OM_BATT_CR2025", False, ["battery", "coin-cell", "3V"]),
        ("batt-nimh-aa", "NiMH AA 1.2V", "1.2 V rechargeable NiMH AA cell (Rint 30 mOhm)", "Source-COM-Battery-Single", "OM_BATT_NIMH", False, ["battery", "nimh", "rechargeable"]),
        ("batt-lifepo4", "LiFePO4 3.2V Cell", "3.2 V lithium iron phosphate cell (Rint 40 mOhm)", "Source-COM-Battery-Single", "OM_BATT_LIFEPO4", False, ["battery", "lifepo4", "3.2V"]),
        ("batt-18650", "Li-Ion 18650 3.7V", "3.7 V nominal 18650 lithium-ion cell (Rint 50 mOhm)", "Source-COM-Battery-Single", "OM_BATT_LIION_1S", False, ["battery", "li-ion", "18650", "3.7V"]),
        ("batt-lipo-1s", "LiPo 1S 3.7V", "3.7 V single-cell LiPo pouch battery (Rint 50 mOhm)", "Source-COM-Battery-Single", "OM_BATT_LIION_1S", False, ["battery", "lipo", "3.7V"]),
        ("batt-9v-pp3", "9V Alkaline Battery", "9.0 V PP3 rectangular alkaline battery (Rint 1.5 Ohm)", "Source-COM-Battery-Multiple", "OM_BATT_9V", True, ["battery", "9V", "PP3"]),
        ("batt-lipo-2s", "LiPo 2S 7.4V Pack", "7.4 V 2-cell series LiPo battery pack (Rint 90 mOhm)", "Source-COM-Battery-Multiple", "OM_BATT_LIPO_2S", False, ["battery", "lipo", "7.4V"]),
        ("batt-lipo-3s", "LiPo 3S 11.1V Pack", "11.1 V 3-cell series LiPo battery pack (Rint 120 mOhm)", "Source-COM-Battery-Multiple", "OM_BATT_LIPO_3S", False, ["battery", "lipo", "11.1V"]),
        ("batt-sla-12v", "Lead-Acid 12V Battery", "12.6 V sealed lead-acid battery (Rint 20 mOhm)", "Source-COM-Battery-Multiple", "OM_BATT_SLA_12V", False, ["battery", "lead-acid", "12V"]),
        ("solar-5v-100ma", "Solar Cell 5V 100mA", "Small 5 V / 100 mA photovoltaic solar module", "Source-COM-Photovoltaic", "OM_SOLAR_5V", True, ["solar", "pv", "energy"]),
        ("solar-6v-1w", "Solar Panel 6V 1W", "6 V / 200 mA photovoltaic solar panel", "Source-COM-Photovoltaic", "OM_SOLAR_6V", False, ["solar", "pv", "energy"]),
    ]
    for pid, name, desc, sym, entry, is_def, tags in batteries:
        add(
            folder="sources", part_id=pid, name=name, category="Batteries & Supplies",
            description=f"{desc}. Behavioural SPICE source model.",
            tags=["source", "power", "behavioural-model", *tags], prefix="BT",
            symbol=sym, default=is_def, sim_kind="subckt",
            model_file="models/sources/batteries.lib", entry=entry,
        )

    # =========================================================================
    # 23. MICROCONTROLLERS (18 parts, schematic-only)
    # =========================================================================
    mcus = [
        ("atmega328p", "ATmega328P", "8-bit AVR microcontroller (32 KB Flash, 20 MHz)", True, ["avr", "arduino", "8-bit"]),
        ("atmega2560", "ATmega2560", "8-bit AVR microcontroller (256 KB Flash, 100-pin)", False, ["avr", "arduino", "mega"]),
        ("attiny85", "ATtiny85", "Compact 8-pin 8-bit AVR microcontroller (8 KB Flash)", False, ["avr", "attiny", "8-pin"]),
        ("attiny13a", "ATtiny13A", "Low-cost 8-pin AVR microcontroller (1 KB Flash)", False, ["avr", "attiny"]),
        ("attiny84", "ATtiny84", "14-pin 8-bit AVR microcontroller (8 KB Flash)", False, ["avr", "attiny"]),
        ("rp2040", "RP2040", "Dual-core ARM Cortex-M0+ microcontroller with PIO", False, ["arm", "pico", "rp2040", "32-bit"]),
        ("rp2350", "RP2350", "Dual-core Cortex-M33 / Hazard3 microcontroller", False, ["arm", "riscv", "rp2350"]),
        ("esp32-wroom-32", "ESP32-WROOM-32", "Dual-core Wi-Fi + Bluetooth LE MCU module", False, ["esp32", "wifi", "ble", "iot"]),
        ("esp32-s3", "ESP32-S3", "Dual-core LX7 Wi-Fi + BLE 5 MCU with USB OTG", False, ["esp32", "wifi", "usb"]),
        ("esp32-c3", "ESP32-C3", "Single-core RISC-V Wi-Fi + BLE 5 MCU", False, ["esp32", "riscv", "wifi"]),
        ("esp8266-12e", "ESP8266-12E", "32-bit Wi-Fi microcontroller module", False, ["esp8266", "wifi", "iot"]),
        ("stm32f103c8t6", "STM32F103C8T6", "72 MHz ARM Cortex-M3 MCU (64 KB Flash, Blue Pill)", False, ["stm32", "arm", "cortex-m3"]),
        ("stm32f411ceu6", "STM32F411CEU6", "100 MHz ARM Cortex-M4 MCU with FPU (512 KB Flash)", False, ["stm32", "arm", "cortex-m4"]),
        ("stm32g030f6", "STM32G030F6", "64 MHz value-line ARM Cortex-M0+ MCU (TSSOP-20)", False, ["stm32", "arm", "cortex-m0+"]),
        ("pic16f877a", "PIC16F877A", "Classic 8-bit 40-pin PIC microcontroller", False, ["pic", "8-bit"]),
        ("pic12f675", "PIC12F675", "8-pin 8-bit PIC microcontroller with 10-bit ADC", False, ["pic", "8-pin"]),
        ("nrf52840", "nRF52840", "ARM Cortex-M4 Bluetooth 5 / Thread / Zigbee SoC", False, ["ble", "arm", "wireless"]),
        ("samd21g18", "ATSAMD21G18", "48 MHz ARM Cortex-M0+ MCU with native USB", False, ["arm", "samd21", "usb"]),
    ]
    for pid, name, desc, is_def, tags in mcus:
        add(
            folder="mcu", part_id=pid, name=name, category="Microcontrollers",
            description=f"{desc}. Schematic-only symbol and pinout.",
            tags=["mcu", "microcontroller", "schematic-only", *tags], prefix="U",
            symbol="IC-Omnia-MCU", default=is_def, sim_kind="none",
        )

    # =========================================================================
    # 24. DISPLAYS, AUDIO & INDICATORS (15 parts)
    # =========================================================================
    displays = [
        ("oled-ssd1306", "SSD1306 128x64 OLED", "0.96 inch 128x64 monochrome I2C OLED display module", True, ["oled", "i2c", "display"]),
        ("lcd-hd44780-16x2", "HD44780 16x2 LCD", "16x2 character LCD display module (I2C/parallel)", False, ["lcd", "character", "display"]),
        ("lcd-hd44780-20x4", "HD44780 20x4 LCD", "20x4 character LCD display module", False, ["lcd", "character", "display"]),
        ("tft-st7735", "ST7735 1.8in TFT", "128x160 color SPI TFT LCD display module", False, ["tft", "spi", "color"]),
        ("7seg-cc", "7-Segment Display (CC)", "Single-digit common-cathode 7-segment LED display", False, ["7-segment", "led", "display"]),
        ("7seg-ca", "7-Segment Display (CA)", "Single-digit common-anode 7-segment LED display", False, ["7-segment", "led", "display"]),
        ("max7219-matrix", "MAX7219 8x8 LED Matrix", "SPI-driven 8x8 LED dot-matrix display module", False, ["led-matrix", "spi", "display"]),
        ("ws2812b", "WS2812B Addressable RGB", "5 V single-wire addressable RGB NeoPixel LED", False, ["rgb", "addressable", "led"]),
    ]
    for pid, name, desc, is_def, tags in displays:
        add(
            folder="indicators", part_id=pid, name=name, category="Displays",
            description=f"{desc}. Schematic-only symbol and pinout.",
            tags=["display", "indicator", "schematic-only", *tags], prefix="DS",
            symbol="Display-Omnia-Module", default=is_def, sim_kind="none",
        )
    # Audio & lamps (behavioural SPICE!)
    for pid, name, desc, sym, entry, is_def, pfx, tags in [
        ("buzzer-piezo", "Piezo Buzzer", "Passive piezoelectric buzzer element (20 nF || 100 kOhm)", "Audio-COM-Buzzer", "OM_BUZZER_PIEZO", True, "LS", ["buzzer", "piezo", "audio"]),
        ("buzzer-active-5v", "Active Buzzer 5V", "5 V self-oscillating magnetic buzzer (160 Ohm)", "Audio-COM-Buzzer", "OM_BUZZER_ACTIVE", False, "LS", ["buzzer", "5V", "audio"]),
        ("speaker-8r", "Speaker 8 Ohm", "8 Ohm dynamic loudspeaker (7.2 Ohm + 0.6 mH voice coil)", "Audio-COM-Loudspeaker", "OM_SPEAKER_8R", True, "LS", ["speaker", "8ohm", "audio"]),
        ("speaker-4r", "Speaker 4 Ohm", "4 Ohm dynamic loudspeaker (3.6 Ohm + 0.4 mH voice coil)", "Audio-COM-Loudspeaker", "OM_SPEAKER_4R", False, "LS", ["speaker", "4ohm", "audio"]),
        ("mic-electret", "Electret Microphone", "2-terminal electret condenser microphone capsule", "Audio-IEEE-Microphone", "OM_MIC_ELECTRET", True, "MK", ["microphone", "electret", "audio"]),
        ("lamp-5v", "Indicator Lamp 5V", "5 V 100 mA miniature filament indicator lamp (50 Ohm)", "Miscellaneous-COM-Lamp-Indicator", "OM_LAMP_5V", True, "LA", ["lamp", "indicator", "5V"]),
        ("lamp-12v", "Indicator Lamp 12V", "12 V 100 mA panel indicator lamp (120 Ohm)", "Miscellaneous-COM-Lamp-Indicator", "OM_LAMP_12V", False, "LA", ["lamp", "indicator", "12V"]),
    ]:
        add(
            folder="indicators", part_id=pid, name=name, category="Indicators",
            description=f"{desc}. Behavioural SPICE load model.",
            tags=["audio-indicator", "behavioural-model", *tags], prefix=pfx,
            symbol=sym, default=is_def, sim_kind="subckt",
            model_file="models/sensors/sensor-families.lib", entry=entry,
        )

    # =========================================================================
    # 25. CONNECTORS (20 parts, schematic-only)
    # =========================================================================
    conns_2 = [
        ("hdr-1x2", "Pin Header 1x2", "2.54 mm pitch 2-pin male/female header", True, ["header", "2.54mm", "2-pin"]),
        ("term-2pin", "Screw Terminal 2-Pin", "5.08 mm pitch 2-position PCB screw terminal block", False, ["terminal", "power", "2-pin"]),
        ("barrel-jack-5.5", "DC Barrel Jack 5.5x2.1mm", "Standard center-positive DC power barrel jack", False, ["dc-jack", "barrel", "power"]),
        ("jst-xh-2pin", "JST-XH 2-Pin", "2.50 mm pitch 2-pin shrouded wire-to-board connector", False, ["jst", "jst-xh", "2-pin"]),
        ("jst-ph-2pin", "JST-PH 2-Pin (LiPo)", "2.00 mm pitch 2-pin LiPo battery connector", False, ["jst", "jst-ph", "battery"]),
        ("sma-rf", "SMA RF Connector", "50 Ohm coaxial SMA RF jack (signal + shield)", False, ["rf", "coax", "sma"]),
        ("test-point-pair", "Test Point Pair", "2-pin probe / ground test point header", False, ["test-point", "probe"]),
        ("ac-mains-inlet", "AC Mains 2-Pin Inlet", "2-pole IEC C8 / PCB mains input connector", False, ["mains", "ac", "power"]),
    ]
    for pid, name, desc, is_def, tags in conns_2:
        add(
            folder="connectors", part_id=pid, name=name, category="Connectors",
            description=f"{desc}. Schematic-only symbol and pinout.",
            tags=["connector", "schematic-only", *tags], prefix="J",
            symbol="Connector-Omnia-2Pin", default=is_def, sim_kind="none",
        )
    conns_4 = [
        ("hdr-1x4", "Pin Header 1x4", "2.54 mm pitch 4-pin header (I2C/UART/power)", True, ["header", "2.54mm", "4-pin"]),
        ("hdr-1x3", "Pin Header 1x3", "2.54 mm pitch 3-pin servo/signal header (4-pin symbol)", False, ["header", "3-pin", "servo"]),
        ("hdr-1x6", "Pin Header 1x6 (FTDI)", "2.54 mm 6-pin UART/FTDI programming header", False, ["header", "uart", "ftdi"]),
        ("hdr-1x8", "Pin Header 1x8", "2.54 mm 8-pin general expansion header", False, ["header", "expansion"]),
        ("hdr-2x3-icsp", "ICSP 2x3 Header", "AVR/SPI 6-pin in-circuit serial programming header", False, ["icsp", "spi", "avr"]),
        ("hdr-2x5-swd", "SWD/JTAG 2x5 Header", "10-pin ARM Cortex SWD/JTAG debug header", False, ["swd", "jtag", "arm"]),
        ("term-4pin", "Screw Terminal 4-Pin", "5.08 mm pitch 4-position PCB screw terminal block", False, ["terminal", "4-pin"]),
        ("usb-c-receptacle", "USB-C Receptacle", "USB Type-C power/data receptacle (VBUS, GND, D+, D-)", False, ["usb", "usb-c", "power"]),
        ("usb-micro-b", "USB Micro-B Receptacle", "USB 2.0 Micro-B receptacle (VBUS, GND, D+, D-)", False, ["usb", "micro-usb"]),
        ("jst-xh-4pin", "JST-XH 4-Pin", "2.50 mm pitch 4-pin JST-XH connector (I2C/stepper)", False, ["jst", "jst-xh", "4-pin"]),
        ("audio-jack-3.5mm", "Audio Jack 3.5mm TRS", "3.5 mm stereo TRS phone jack (Tip, Ring, Sleeve)", False, ["audio", "trs", "jack"]),
        ("rj45-ethernet", "RJ45 Ethernet Jack", "8P8C modular RJ45 Ethernet / RS-485 jack", False, ["rj45", "ethernet", "network"]),
    ]
    for pid, name, desc, is_def, tags in conns_4:
        add(
            folder="connectors", part_id=pid, name=name, category="Connectors",
            description=f"{desc}. Schematic-only symbol and pinout.",
            tags=["connector", "schematic-only", *tags], prefix="J",
            symbol="Connector-Omnia-4Pin", default=is_def, sim_kind="none",
        )

    return out


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--write", action="store_true", help="write generated part manifests")
    args = parser.parse_args()

    files = build_all()
    existing = set(PARTS_DIR.glob("*/cat-*.toml"))
    stale = existing - files.keys()
    if args.write:
        for path in stale:
            path.unlink()
        for path, text in sorted(files.items()):
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(text, encoding="utf-8")
        print(f"Wrote {len(files)} CC0 catalog part manifests")
    else:
        if stale:
            raise SystemExit(f"Unexpected stale generated manifests: {sorted(stale)}")
        for path, text in sorted(files.items()):
            if not path.exists() or path.read_text(encoding="utf-8") != text:
                raise SystemExit(f"Stale or missing generated manifest: {path}")
        print(f"Checked {len(files)} CC0 catalog part manifests")


if __name__ == "__main__":
    main()
