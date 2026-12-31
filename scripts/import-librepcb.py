#!/usr/bin/env python3
"""Reproduce the reviewed LibrePCB Base subset. Python 3.11+, local Git objects only."""
import argparse
import hashlib
import json
import re
import runpy
import subprocess
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
BUILD = runpy.run_path(str(ROOT / "skills/omnia-component/scripts/build.py"))
REV = "e0c23b51a6551ac42cda4fce27c2ed087f68d69e"
LICENSE_SHA = "36ffd9dc085d529a7e60e1276d73ae5a030b020313e6c5408593a6ae2af39673"
SOURCE = "https://github.com/LibrePCB-Libraries/LibrePCB_Base.lplib"
# Reviewed ordering codes only. Variants with other lead forms are separate devices.
GRADES = {"BC546": "B", "BC547": "BC", "BC549": "ABC",
          "BC556": "ABC", "BC557": "ABC", "BC558": "ABC", "BC559": "ABC"}


def require(ok, message):
    if not ok:
        raise ValueError(message)


def mapped_pins(device, read, kind, package):
    """Join device pad UUIDs through the pinned package and component, then verify polarity."""
    def related(field, folder):
        uid, = re.findall(rf"^ \({field} ([0-9a-f-]{{36}})\)$", device, re.M)
        return read(f"{folder}/{uid}/{field}.lp").decode()

    cmp = related("component", "cmp")
    pkg = related("package", "pkg")
    require(f'\n (name "{kind}")' in cmp and f'\n (name "{package}")' in pkg,
            f"Unexpected component or package for {kind} {package}")
    pads = dict(re.findall(r'^ \(pad (\S+) \(name "(\d+)"\)', pkg, re.M))
    signals = dict(re.findall(r'^ \(signal (\S+) \(name "(\w+)"\)', cmp, re.M))
    links = re.findall(r'^ \(pad (\S+) \(optional false\)\n  \(signal (\S+)\)', device, re.M)
    expected = {"a": "2", "k": "1"} if kind == "Diode" else {"c": "1", "b": "2", "e": "3"}
    require(len(links) == device.count("\n (pad ") == len(pads) == len(signals) == len(expected),
            "Unexpected terminal count")
    names = {"C": "k"} if kind == "Diode" else {}
    pins = {names.get(signals[s], signals[s].lower()): pads[p] for p, s in links}
    require(pins == expected, f"Pin mismatch: {pins} vs {expected}")
    return expected


def record(base, code, raw, read):
    device = raw.decode()
    uid = device.splitlines()[0].split()[1]
    manufacturer = "Vishay" if base.startswith("1N400") else "Diotec Semiconductor"
    require(f'\n (part "{code}" (manufacturer "{manufacturer}")' in device
            and "\n (deprecated false)" in device, f"Missing or deprecated {code}")
    if base.startswith("BC"):
        polarity = "NPN" if base.startswith("BC54") else "PNP"
        kind, package, physical = f"Transistor {polarity}", "TO-92-WIDE", "TO-92, 2.54 mm"
        symbol = "Transistor-COM-BJT-" + polarity
        model, entry = "transistors/gain-classes.lib", f"OM_{polarity}_{code[-1]}"
        sheet = "bc546" if polarity == "NPN" else "bc556"
        evidence = f"Diotec {sheet.upper()} series, 2026-03-30, p. 1, transistor diagram C1 B2 E3"
        description = f"{polarity} transistor, gain group {code[-1]}"
    else:
        kind, symbol = "Diode", "Diode-COM-Standard-Pkg-KA"
        if base == "1N4148":
            package, physical = "DO-204AH", "DO-35"
            model, entry = "diodes/diode-signal.lib", "DIODE_SIGNAL"
            sheet, description = "1n4148", "Switching diode"
            evidence = "Diotec 1N4148, 2023-08-17, p. 1, axial drawing and diode symbol"
        else:
            package, physical = "DO-204AL", "DO-41"
            model, entry = "diodes/rectifier.lib", "OM_RECT"
            sheet, description = None, "Silicon rectifier"
            evidence = "Vishay 88503, 29-Apr-2020, p. 1, Mechanical Data, band marks cathode"
        evidence += ". LibrePCB pad 1 is the cathode, pad 2 the anode"
    pins = mapped_pins(device, read, kind, package)
    suffix = "-" + code[-1].lower() if base.startswith("BC") else ""
    return dict(id="lp-" + uid + suffix, name=code + " (approx.)",
                description=f"{description}. Generic simulation only. No device-specific ratings",
                package=physical, package_pins=pins, pin_evidence=evidence, symbol=symbol,
                manufacturer=manufacturer, order_code=code,
                datasheet=f"https://diotec.com/request/datasheet/{sheet}.pdf" if sheet
                else "https://www.vishay.com/docs/88503/1n4001.pdf",
                device=uid, sha256=hashlib.sha256(raw).hexdigest(),
                simulation="model", model_source="models/" + model, entry=entry,
                model_permission="CC0-1.0", terminals=list(pins),
                terminal_evidence=f"{entry} in {model}, SPICE order " + ", ".join(pins))


def collect(repo):
    def git(*args):
        return subprocess.check_output(["git", "--no-replace-objects", "-C", repo, *args])

    def read(path):
        return git("cat-file", "blob", f"{REV}:{path}")

    require(hashlib.sha256(read("LICENSE.txt")).hexdigest() == LICENSE_SHA,
            "Unreviewed LibrePCB licence")
    wanted = {f"1N400{i}": [f"1N400{i}-E3/54"] for i in range(1, 8)}
    wanted["1N4148"] = ["1N4148"]
    wanted.update({base: [base + g for g in grades] for base, grades in GRADES.items()})
    records = []
    for base, codes in wanted.items():
        path, = git("grep", "-l", "-F", f' (name "{base}")', REV,
                    "--", "dev/*/device.lp").decode().splitlines()
        raw = read(path.removeprefix(REV + ":"))
        for code in codes:
            records.append(record(base, code, raw, read))
    return dict(repository=SOURCE, revision=REV, license="CC0-1.0",
                license_sha256=LICENSE_SHA, parts=records)


def render(data):
    require((data["repository"], data["revision"], data["license"], data["license_sha256"])
            == (SOURCE, REV, "CC0-1.0", LICENSE_SHA), "Unknown provenance")
    files = {}
    for part in data["parts"]:
        require(part["model_permission"] == "CC0-1.0" and part["simulation"] == "model",
                "Expected a CC0 model")
        require(re.fullmatch(r"[0-9a-f]{64}", part["sha256"]) and
                part["id"].startswith("lp-" + part["device"]) and
                part["name"] == part["order_code"] + " (approx.)", "Incomplete device record")
        expected = {"a": "2", "k": "1"} if part["symbol"] == "Diode-COM-Standard-Pkg-KA" else {
            "c": "1", "b": "2", "e": "3"}
        require(part["package_pins"] == expected, "Unexpected physical pin mapping")
        model = part["model_source"]
        require(model in {"models/diodes/rectifier.lib", "models/diodes/diode-signal.lib",
                          "models/transistors/gain-classes.lib"}, "Unreviewed model")
        slug, text = BUILD["manifest"](part, (ROOT / "library" / model).read_bytes())
        tags = [part["manufacturer"], part["order_code"], "generic approximation"]
        text = text.replace("\n[symbol]", f"tags = {json.dumps(tags)}\n\n[symbol]")
        text = text.replace("\n\n\n[sim]", "\n\n[sim]")
        text = text.replace('file = "model.lib"', f'file = "{model}"')
        text += f'\n[license]\nspdx = "CC0-1.0"\nsource = "{model}"\n'
        path = ROOT / "library/parts" / model.split("/")[1] / (slug + ".toml")
        require(slug.startswith("lp-") and path not in files, f"Unexpected id {slug}")
        files[path] = "# Generated by scripts/import-librepcb.py\n" + text
    return files


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--repo", type=Path, help="local LibrePCB Base clone at pinned revision")
    parser.add_argument("--write", action="store_true", help="refresh records and built-ins")
    parser.add_argument("--pack", type=Path, help="create a new folder of native .opart archives")
    parser.add_argument("--xtask", type=Path, help="compiled xtask for --pack")
    args = parser.parse_args()
    if args.pack and not args.xtask:
        parser.error("--pack requires --xtask")
    evidence = ROOT / "docs/librepcb-parts.json"
    if args.write and not args.repo:
        parser.error("--write requires --repo")
    data = collect(args.repo) if args.repo else json.loads(evidence.read_bytes(),
                                                         object_pairs_hook=BUILD["unique"])
    files = render(data)
    extra = set((ROOT / "library/parts").glob("*/lp-*.toml")) - files.keys()
    require(not extra, f"Unexpected generated files: {extra}")
    files[evidence] = json.dumps(data, indent=2) + "\n"
    for path, text in files.items():
        if args.write:
            path.write_bytes(text.encode())
        else:
            require(path.read_text(encoding="utf-8") == text, f"Stale file: {path}")
    if args.pack:
        args.pack.mkdir(parents=True, exist_ok=False)
        for part in data["parts"]:
            record_path = args.pack / (part["id"] + ".json")
            record_path.write_bytes((json.dumps(part, indent=2) + "\n").encode())
            BUILD["build"](argparse.Namespace(record=record_path, out=args.pack,
                           model=ROOT / "library" / part["model_source"],
                           xtask=args.xtask, repo=None))
        (args.pack / evidence.name).write_bytes(evidence.read_bytes())
    print(f"Checked {len(data['parts'])} LibrePCB variants")


if __name__ == "__main__":
    main()
