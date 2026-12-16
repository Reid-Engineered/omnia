#!/usr/bin/env python3
"""MC0.2 probe images: hand-assembled ATmega328P programs and their expected results.

Every instruction word below was encoded by hand from the AVR Instruction Set Manual
(Microchip DS40002198) and is written out literally. `encode()` re-derives each word from its
operand fields as a cross-check, so a typo in a literal fails the script instead of producing a
wrong probe. Nothing here invokes an assembler or toolchain.

Outputs (next to this script):
  <id>.bin       raw little-endian flash image, word 0 at byte 0
  <id>.hex       the same image as Intel HEX (data records + EOF)
  expected.json  hand-counted expected results, cycle numbers counted from reset (cycle 0)

Cycle convention used for every expectation: an instruction that starts at cycle c and takes n
cycles completes at boundary c + n. An I/O register write takes effect at the completion
boundary, so a pin edge "at cycle k" means the boundary after k cycles have elapsed.

Usage: python3 -I gen_probes.py
"""

import json
import pathlib

HERE = pathlib.Path(__file__).resolve().parent

# I/O addresses (I/O space, not data space) from the ATmega328P register summary.
PINB, DDRB, PORTB = 0x03, 0x04, 0x05
PIND = 0x09
SPL, SPH, SREG = 0x3D, 0x3E, 0x3F


def encode(op, *a):
    """Re-derive one instruction word from its fields (cross-check only)."""
    if op == "SBI":  # 1001 1010 AAAA Abbb
        io, bit = a
        return 0x9A00 | (io << 3) | bit
    if op == "CBI":  # 1001 1000 AAAA Abbb
        io, bit = a
        return 0x9800 | (io << 3) | bit
    if op == "RJMP":  # 1100 kkkk kkkk kkkk, PC <- PC + k + 1
        (k,) = a
        return 0xC000 | (k & 0x0FFF)
    if op == "IN":  # 1011 0AAd dddd AAAA
        d, io = a
        return 0xB000 | ((io & 0x30) << 5) | (d << 4) | (io & 0x0F)
    if op == "LDI":  # 1110 KKKK dddd KKKK, d = 16..31
        d, k = a
        return 0xE000 | ((k & 0xF0) << 4) | ((d - 16) << 4) | (k & 0x0F)
    if op == "STS":  # 1001 001d dddd 0000, then the 16-bit data address
        d, _addr = a
        return 0x9200 | (d << 4)
    raise ValueError(op)


def check(word, op, *a):
    got = encode(op, *a)
    assert got == word, f"{op} {a}: literal {word:#06x} != encoded {got:#06x}"
    return word


# Each probe: list of (word, assembly text). Two-word instructions list both words.
PROBES = {
    # MCTC3: SBI DDRB,5 then SBI PORTB,5 / CBI PORTB,5 / RJMP back to the SBI.
    "mctc3": [
        (check(0x9A25, "SBI", DDRB, 5), "sbi DDRB,5      ; 2 cycles, cycles 0-1"),
        (check(0x9A2D, "SBI", PORTB, 5), "sbi PORTB,5     ; 2 cycles"),
        (check(0x982D, "CBI", PORTB, 5), "cbi PORTB,5     ; 2 cycles"),
        (check(0xCFFD, "RJMP", -3), "rjmp .-6        ; 2 cycles, back to word 1"),
    ],
    # Loopback (MCTC4 phase): PB5 is wired to PD2 by the harness. Reads PIND at cycles 4, 5, 6.
    "loopback": [
        (check(0x9A25, "SBI", DDRB, 5), "sbi DDRB,5      ; cycles 0-1"),
        (check(0x9A2D, "SBI", PORTB, 5), "sbi PORTB,5     ; cycles 2-3, PB5 high at boundary 4"),
        (check(0xB109, "IN", 16, PIND), "in r16,PIND     ; cycle 4"),
        (check(0xB119, "IN", 17, PIND), "in r17,PIND     ; cycle 5"),
        (check(0xB129, "IN", 18, PIND), "in r18,PIND     ; cycle 6"),
        (check(0xCFFF, "RJMP", -1), "rjmp .-2        ; park"),
    ],
    # External input phase: harness drives PD2 high at boundary 3. INs execute in cycles 0..7.
    "inject": [
        (check(0xB109, "IN", 16, PIND), "in r16,PIND     ; cycle 0"),
        (check(0xB119, "IN", 17, PIND), "in r17,PIND     ; cycle 1"),
        (check(0xB129, "IN", 18, PIND), "in r18,PIND     ; cycle 2"),
        (check(0xB139, "IN", 19, PIND), "in r19,PIND     ; cycle 3 (PD2 changes at boundary 3)"),
        (check(0xB149, "IN", 20, PIND), "in r20,PIND     ; cycle 4"),
        (check(0xB159, "IN", 21, PIND), "in r21,PIND     ; cycle 5"),
        (check(0xB169, "IN", 22, PIND), "in r22,PIND     ; cycle 6"),
        (check(0xB179, "IN", 23, PIND), "in r23,PIND     ; cycle 7"),
        (check(0xCFFF, "RJMP", -1), "rjmp .-2        ; park"),
    ],
    # Reset state as seen by firmware.
    "reset": [
        (check(0xB70D, "IN", 16, SPL), "in r16,SPL"),
        (check(0xB71E, "IN", 17, SPH), "in r17,SPH"),
        (check(0xB72F, "IN", 18, SREG), "in r18,SREG"),
        (check(0xB134, "IN", 19, DDRB), "in r19,DDRB"),
        (check(0xB145, "IN", 20, PORTB), "in r20,PORTB"),
        (check(0xCFFF, "RJMP", -1), "rjmp .-2        ; park"),
    ],
    # Unsupported-operation probes: the operation under test is the first instruction after any
    # setup. A core that executes it silently reaches the parking RJMP.
    "u-reserved-0001": [
        (0x0001, ".word 0x0001    ; reserved: 0000 0000 xxxx xxxx other than NOP"),
        (check(0xCFFF, "RJMP", -1), "rjmp .-2"),
    ],
    "u-reserved-ffff": [
        (0xFFFF, ".word 0xffff    ; reserved: SBRS form with bit 3 set"),
        (check(0xCFFF, "RJMP", -1), "rjmp .-2"),
    ],
    "u-eijmp": [
        (0x9419, "eijmp           ; not on ATmega328P (no EIND)"),
        (check(0xCFFF, "RJMP", -1), "rjmp .-2"),
    ],
    "u-des": [
        (0x940B, "des 0           ; XMEGA only"),
        (check(0xCFFF, "RJMP", -1), "rjmp .-2"),
    ],
    "u-elpm": [
        (0x95D8, "elpm            ; not on ATmega328P (32 KiB flash, no RAMPZ)"),
        (check(0xCFFF, "RJMP", -1), "rjmp .-2"),
    ],
    "u-spm-zplus": [
        (0x95F8, "spm Z+          ; AVRxm/AVRxt only"),
        (check(0xCFFF, "RJMP", -1), "rjmp .-2"),
    ],
    "u-sts-unmapped": [
        (check(0xE800, "LDI", 16, 0x80), "ldi r16,0x80"),
        (check(0x9300, "STS", 16, 0x0900), "sts 0x0900,r16  ; one past RAMEND 0x08FF"),
        (0x0900, ""),
        (check(0xCFFF, "RJMP", -1), "rjmp .-2"),
    ],
    "u-clkpr": [
        (check(0xE800, "LDI", 16, 0x80), "ldi r16,0x80    ; CLKPCE"),
        (check(0x9300, "STS", 16, 0x61), "sts CLKPR,r16"),
        (0x0061, ""),
        (check(0xE001, "LDI", 16, 0x01), "ldi r16,0x01    ; divide by 2"),
        (check(0x9300, "STS", 16, 0x61), "sts CLKPR,r16   ; clock change"),
        (0x0061, ""),
        (check(0xCFFF, "RJMP", -1), "rjmp .-2"),
    ],
}


def mctc3_expected(limit):
    """Hand count: SBI DDRB ends at 2 (PB5 driven low), loop body SBI(2) CBI(2) RJMP(2)."""
    rows = [{"cycle": 0, "state": "Z"}, {"cycle": 2, "state": "0"}]
    c = 2
    while True:
        rise, fall = c + 2, c + 4
        if rise > limit:
            break
        rows.append({"cycle": rise, "state": "1"})
        if fall <= limit:
            rows.append({"cycle": fall, "state": "0"})
        c += 6
    return rows


EXPECTED = {
    "_convention": "cycle = completion boundary counted from reset; PD2 sample phase per MCINV2 "
    "proposal: a pad change at boundary c is visible to a read executing in cycle c+1 or later "
    "(datasheet DS40002061B section 14.2.4, software-assigned pin read needs one NOP)",
    "mctc3": {
        "cycles": 100,
        "pb5": mctc3_expected(100),
        "rule": "rising edges six cycles apart, two cycles high, four low",
    },
    "loopback": {"cycles": 12, "regs": {"r16": 0x00, "r17": 0x04, "r18": 0x04}},
    "inject": {
        "cycles": 12,
        "inject_cycle": 3,
        "regs": {"r16": 0, "r17": 0, "r18": 0, "r19": 0, "r20": 4, "r21": 4, "r22": 4, "r23": 4},
    },
    "reset": {
        "cycles": 5,
        "regs": {"r16": 0xFF, "r17": 0x08, "r18": 0x00, "r19": 0x00, "r20": 0x00},
        "pc_words_at_5": 5,
    },
    "unsupported": {
        "u-reserved-0001": "trap",
        "u-reserved-ffff": "trap",
        "u-eijmp": "trap (not in ATmega328P instruction set)",
        "u-des": "trap (not in ATmega328P instruction set)",
        "u-elpm": "trap (not in ATmega328P instruction set)",
        "u-spm-zplus": "trap (not in ATmega328P instruction set)",
        "u-sts-unmapped": "report (outside the data space); hardware behaviour is not specified",
        "u-clkpr": "the MCD3 adapter must trap a clock change at first use",
    },
}


def ihex(data):
    out = []
    for off in range(0, len(data), 16):
        chunk = data[off : off + 16]
        rec = [len(chunk), (off >> 8) & 0xFF, off & 0xFF, 0x00, *chunk]
        rec.append((-sum(rec)) & 0xFF)
        out.append(":" + "".join(f"{b:02X}" for b in rec))
    out.append(":00000001FF")
    return "\n".join(out) + "\n"


def main():
    listing = []
    for name, prog in PROBES.items():
        data = bytearray()
        listing.append(f"; {name}")
        for i, (word, text) in enumerate(prog):
            data += word.to_bytes(2, "little")
            listing.append(f"  {i:04x}: {word:04x}  {text}".rstrip())
        (HERE / f"{name}.bin").write_bytes(bytes(data))
        (HERE / f"{name}.hex").write_text(ihex(bytes(data)))
    (HERE / "listing.txt").write_text("\n".join(listing) + "\n")
    (HERE / "expected.json").write_text(json.dumps(EXPECTED, indent=1) + "\n")


if __name__ == "__main__":
    main()
