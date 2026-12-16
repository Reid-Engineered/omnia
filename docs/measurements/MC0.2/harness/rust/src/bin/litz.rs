//! MC0.2 harness for litz-avr 0.17.0 (`Machine::new()` is the ATmega328P).
use litz_avr::Machine;
use omnia_mc02_probes::{Core, Options, run};
use std::time::Instant;

struct Litz(Machine);

// Arduino Uno numbering in litz-avr: PD2 is host pin 2.
const PD2: u8 = 2;

impl Core for Litz {
    fn step(&mut self) -> Result<(), String> {
        self.0.step().map(|_| ()).map_err(|f| f.to_string())
    }
    fn cycles(&self) -> u64 {
        self.0.cycles()
    }
    fn pc(&self) -> u32 {
        self.0.pc()
    }
    fn sp(&self) -> u32 {
        u32::from(self.0.cpu().sp())
    }
    fn sreg(&self) -> u8 {
        let s = self.0.cpu().sreg();
        (0..8).fold(0, |acc, b| acc | (u8::from(s.get(b)) << b))
    }
    fn reg(&self, index: u8) -> u8 {
        self.0.cpu().reg(index)
    }
    fn data(&self, address: u16) -> u8 {
        // Port index 0 is PORTB in litz-avr's ATmega328P table.
        let p = self.0.peripherals();
        match address {
            0x24 => p.gpio.ddr(0),
            0x25 => p.gpio.port(0),
            0x61 => p.clock_prescale,
            _ => 0,
        }
    }
    fn set_pd2(&mut self, high: bool) {
        self.0.set_input(PD2, high);
    }
}

fn main() {
    let opt = Options::from_args();
    let t0 = Instant::now();
    let mut m = Machine::new();
    m.load_bin(&opt.image, 0).expect("load");
    m.boot();
    for pin in 0..8 {
        m.set_input(pin, false);
    }
    run(&mut Litz(m), &opt, t0);
}
