#!/usr/bin/env python3
"""Build one Omnia part from an evidence record. Python 3.11+, standard library."""
import argparse
import json
import math
import re
import subprocess
import tempfile
import tomllib
import zipfile
from pathlib import Path

SYMBOLS = json.loads((Path(__file__).resolve().parents[1] / "references/symbols.json").read_text())
IDEAL = {
    "Resistor-IEEE-Standard": ("resistor", "resistance", "ohm"),
    "Capacitor-IEEE-NonPolarized": ("capacitor", "capacitance", "F"),
    "Inductor-COM-Air": ("inductor", "inductance", "H"),
}
DEVICES = {
    "Diode-COM-Standard": ("D", ["a", "k"]),
    "Diode-COM-Standard-Pkg-KA": ("D", ["a", "k"]),
    "Transistor-COM-BJT-NPN": ("NPN", ["c", "b", "e"]),
    "Transistor-COM-BJT-PNP": ("PNP", ["c", "b", "e"]),
}


def require(condition, message):
    if not condition:
        raise ValueError(message)


def unique(pairs):
    result = {}
    for key, value in pairs:
        require(key not in result, f"Duplicate JSON key {key}")
        result[key] = value
    return result


def string(data, key):
    value = data.get(key)
    require(isinstance(value, str) and value.strip() and value.isprintable(),
            f"Expected a nonempty single line for {key}")
    return value.strip()


def quote(value):
    return json.dumps(value, ensure_ascii=False)


def manifest(data, model):
    slug = string(data, "id")
    require(re.fullmatch(r"[a-z0-9][a-z0-9._-]{0,63}", slug), "Invalid PK2 part ID")
    name = string(data, "symbol")
    require(name in SYMBOLS, "No matching Omnia symbol. Check references/symbols.json")
    symbol = SYMBOLS[name]
    pins = symbol["pins"]
    physical = data["package_pins"]
    require(isinstance(physical, dict) and set(physical) == set(pins),
            f"Expected a package pin for each of {list(pins)}")
    numbers = [string(physical, pin) for pin in pins]
    require(len(set(n.casefold() for n in numbers)) == len(pins), "Repeated physical pin")
    package = string(data, "package")
    source = string(data, "datasheet")
    string(data, "pin_evidence")
    desc = f"{string(data, 'description')} ({package}). Package pins " + ", ".join(
        f"{key}={number}" for key, number in zip(pins, numbers))
    require(len(desc.encode()) <= 2048, "Description exceeds PK7")
    fields = {"id": slug, "name": string(data, "name"), "category": symbol["category"],
              "description": desc, "designator_prefix": symbol["prefix"]}
    if source.startswith(("http://", "https://")):
        fields["datasheet"] = source
    kind = string(data, "simulation")
    params = []
    order = []
    sim = ["[sim]", f"kind = {quote(kind)}"]
    require((model is not None) == (kind in ("model", "subckt")),
            "Supply --model only for model or subckt, and always for those modes")
    if kind == "primitive":
        require(name in IDEAL, "Ideal mode supports only R, nonpolar C or air-core L")
        primitive, param, unit = IDEAL[name]
        value = data["value_si"]
        require(type(value) in (int, float) and math.isfinite(value) and value > 0,
                f"Expected a positive nominal value in {unit}")
        fields["primary_param"] = param
        params = [f"[params.{param}]", 'kind = "real"', f"unit = {quote(unit)}",
                  f"default = {quote(str(float(value)))}"]
        sim.append(f"primitive = {quote(primitive)}")
        order = list(pins)
    elif kind in ("model", "subckt"):
        for key in ("model_source", "model_permission", "terminal_evidence"):
            string(data, key)
        entry = string(data, "entry")
        order = data["terminals"]
        require(isinstance(order, list) and len(order) == len(pins) and set(order) == set(pins),
                "Terminals must list every logical pin exactly once in SPICE order")
        sim.extend(['file = "model.lib"', f"entry = {quote(entry)}"])
        if kind == "model":
            require(name in DEVICES, "Use a compatible .subckt for this device")
            device, expected = DEVICES[name]
            require(order == expected, f"Expected {device} terminal order {expected}")
            pattern = r"(?im)^[ \t]*\.model[ \t]+" + re.escape(entry) + r"[ \t]+" + device + r"(?=[\s(]|$)"
            require(re.search(pattern, model.decode("utf-8-sig")), f"Missing {device} model {entry}")
            sim.append(f'spice_prefix = {quote(symbol["prefix"])}')
    else:
        require(kind == "none", "Unknown simulation mode")
    if order:
        sim.append("pins = " + quote([pins[key][0] for key in order]))
        if name == "IC-COM-OpAmp":
            sim.extend(["[sim.supply]", 'pins = ["8", "4"]'])
    lines = ["schema = 1"] + [f"{k} = {quote(v)}" for k, v in fields.items()]
    lines.extend(["", "[symbol]", f"builtin = {quote(name)}"])
    for key, (number, role) in pins.items():
        lines.extend(["", "[[pins]]", f"number = {quote(number)}", f"name = {quote(key)}",
                      f"role = {quote(role)}"])
    text = "\n".join(lines + [""] + params + [""] + sim) + "\n"
    tomllib.loads(text)
    return slug, text


def build(args):
    data = json.loads(args.record.read_text(encoding="utf-8"), object_pairs_hook=unique)
    model = None
    if args.model:
        require(args.repo or args.xtask, "SPICE imports require the native Omnia validator")
        with args.model.open("rb") as file:
            model = file.read(2 * 1024 * 1024 + 1)
        require(0 < len(model) <= 2 * 1024 * 1024, "Expected a model file up to 2 MiB")
    slug, text = manifest(data, model)
    args.out.mkdir(parents=True, exist_ok=True)
    destination = args.out / (slug + ".opart")
    require(not destination.exists(), f"Already exists: {destination}")
    with tempfile.TemporaryDirectory() as tmp:
        folder = Path(tmp) / "source"
        folder.mkdir()
        (folder / "part.toml").write_bytes(text.encode())
        if model:
            (folder / "model.lib").write_bytes(model)
        archive = Path(tmp) / "part.opart"
        if args.repo or args.xtask:
            cmd = [str(args.xtask.resolve())] if args.xtask else ["cargo", "xtask"]
            subprocess.run(cmd + ["part", "pack", str(folder), str(archive)],
                           cwd=args.repo, check=True)
            verification = "Omnia native pack and validation passed"
        else:
            with zipfile.ZipFile(archive, "x", compression=zipfile.ZIP_STORED) as z:
                z.writestr(zipfile.ZipInfo("part.toml"), text.encode())
            verification = "Portable structural checks only. Native validation pending"
        with zipfile.ZipFile(archive) as z:
            require(z.testzip() is None and sorted(z.namelist()) == sorted(p.name for p in folder.iterdir()),
                    "Unexpected archive contents")
            for file in folder.iterdir():
                require(z.read(file.name) == file.read_bytes(), "Archive round-trip failed")
        with destination.open("xb") as out:
            out.write(archive.read_bytes())
    print(verification)
    print(destination)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("record", type=Path)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--model", type=Path)
    native = parser.add_mutually_exclusive_group()
    native.add_argument("--repo", type=Path, help="Trusted Omnia checkout with cargo xtask")
    native.add_argument("--xtask", type=Path, help="Trusted compiled Omnia xtask executable")
    try:
        build(parser.parse_args())
    except (ValueError, KeyError, TypeError, AttributeError, OverflowError, OSError,
            subprocess.CalledProcessError, zipfile.BadZipFile) as error:
        parser.exit(1, f"Cannot build component: {error}\n")
