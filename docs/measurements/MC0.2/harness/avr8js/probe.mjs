// MC0.2 probe harness for AVR8js (research only, outside the Omnia build).
//
// Usage: node probe.mjs <image.bin> <cycles> [--loopback] [--inject C] [--bench] [--sram N]
// Prints JSON lines in the shared harness format (see ../README.md).
import { readFileSync } from 'node:fs';
import { CPU, avrInstruction, AVRIOPort, portBConfig, portDConfig } from 'avr8js';

const args = process.argv.slice(2);
const image = readFileSync(args[0]);
const limit = Number(args[1]);
const loopback = args.includes('--loopback');
const bench = args.includes('--bench');
const injectAt = args.includes('--inject') ? Number(args[args.indexOf('--inject') + 1]) : -1;
// ATmega328P has 2 KiB SRAM; AVR8js defaults to 8192 bytes when this is omitted.
const sram = args.includes('--sram') ? Number(args[args.indexOf('--sram') + 1]) : 2048;

const flash = new Uint16Array(0x4000); // 32 KiB, erased
flash.fill(0xffff);
for (let i = 0; i + 1 < image.length; i += 2) flash[i >> 1] = image[i] | (image[i + 1] << 8);

const t0 = process.hrtime.bigint();
const cpu = new CPU(flash, sram);
const portB = new AVRIOPort(cpu, portBConfig);
const portD = new AVRIOPort(cpu, portDConfig);
for (let i = 0; i < 8; i++) portD.setPin(i, false);

const out = (o) => bench || process.stdout.write(JSON.stringify(o) + '\n');
const pb5 = () => (cpu.data[0x24] & 0x20 ? (cpu.data[0x25] & 0x20 ? '1' : '0') : 'Z');
const regs = (lo, hi) => {
  const r = {};
  for (let i = lo; i <= hi; i++) r['r' + i] = cpu.data[i];
  return r;
};

let nonzero = 0;
for (let i = 0; i < 32; i++) if (cpu.data[i]) nonzero++;
out({ kind: 'init', pc: cpu.pc, sp: cpu.SP, sreg: cpu.data[0x5f], cycles: cpu.cycles, regs_nonzero: nonzero });

let state = pb5();
out({ kind: 'edge', cycle: cpu.cycles, pin: 'PB5', state });
let injected = false;
let edges = 0;
let instructions = 0;
const t1 = process.hrtime.bigint();
while (cpu.cycles < limit) {
  if (injectAt >= 0 && !injected && cpu.cycles >= injectAt) {
    portD.setPin(2, true);
    injected = true;
    out({ kind: 'inject', cycle: cpu.cycles, pin: 'PD2', state: '1' });
  }
  const pcBefore = cpu.pc;
  const cyclesBefore = cpu.cycles;
  avrInstruction(cpu);
  cpu.tick();
  instructions++;
  if (cpu.cycles === cyclesBefore) {
    out({ kind: 'trap', cycle: cpu.cycles, pc: pcBefore, detail: 'no cycles retired' });
    break;
  }
  const now = pb5();
  if (now !== state) {
    state = now;
    edges++;
    out({ kind: 'edge', cycle: cpu.cycles, pin: 'PB5', state });
    if (loopback) portD.setPin(2, state === '1');
  }
}
const t2 = process.hrtime.bigint();
if (bench) {
  process.stdout.write(
    JSON.stringify({
      kind: 'bench',
      cycles: cpu.cycles,
      instructions,
      edges,
      setup_ns: Number(t1 - t0),
      run_ns: Number(t2 - t1),
    }) + '\n',
  );
} else {
  out({
    kind: 'end',
    cycle: cpu.cycles,
    pc: cpu.pc,
    sp: cpu.SP,
    sreg: cpu.data[0x5f],
    instructions,
    clkpr: cpu.data[0x61],
    regs: regs(16, 23),
  });
}
