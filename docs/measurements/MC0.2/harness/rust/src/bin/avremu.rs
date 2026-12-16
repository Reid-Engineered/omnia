//! MC0.2 harness for avr-emulator 0.1.2 (CPU only, `Profile::avre_plus()` with a 16-bit PC).
//!
//! The crate has no device model: the host owns SRAM, I/O registers and pins. This harness
//! supplies the smallest host it can: plain storage for every I/O register, with PIND (I/O
//! 0x09) returning the PD2 pad level immediately. Input phase therefore reflects this harness,
//! not the crate. SP and the data-space bounds are left exactly as the crate initialises them.
use avr_emulator::{Cpu, DataBus, IoBus, NoHooks, Profile, ProgramBus};
use omnia_mc02_probes::{Core, Options, run};
use std::time::Instant;

struct Flash(Vec<u16>);
impl ProgramBus for Flash {
    fn read_word(&mut self, word_address: u32) -> u16 {
        self.0.get(word_address as usize).copied().unwrap_or(0xFFFF)
    }
}

/// SRAM 0x0100..=0x08FF; anything else reads 0 and ignores writes (host choice).
struct Sram([u8; 0x900]);
impl DataBus for Sram {
    fn read(&mut self, address: u32) -> u8 {
        self.0.get(address as usize).copied().unwrap_or(0)
    }
    fn write(&mut self, address: u32, value: u8) {
        if let Some(b) = self.0.get_mut(address as usize) {
            *b = value;
        }
    }
}

struct Io {
    regs: [u8; 64],
    pd2: bool,
}
impl IoBus for Io {
    fn read_io(&mut self, address: u8) -> u8 {
        if address == 0x09 {
            return u8::from(self.pd2) << 2;
        }
        self.regs[usize::from(address & 63)]
    }
    fn write_io(&mut self, address: u8, value: u8) {
        self.regs[usize::from(address & 63)] = value;
    }
}

struct AvrEmu {
    cpu: Cpu,
    flash: Flash,
    sram: Sram,
    io: Io,
}

impl Core for AvrEmu {
    fn step(&mut self) -> Result<(), String> {
        self.cpu
            .step(&mut self.flash, &mut self.sram, &mut self.io, &mut NoHooks)
            .map(|_| ())
            .map_err(|e| format!("{e:?}"))
    }
    fn cycles(&self) -> u64 {
        self.cpu.total_cycles()
    }
    fn pc(&self) -> u32 {
        self.cpu.pc()
    }
    fn sp(&self) -> u32 {
        self.cpu.sp()
    }
    fn sreg(&self) -> u8 {
        self.cpu.sreg()
    }
    fn reg(&self, index: u8) -> u8 {
        self.cpu.register(index)
    }
    fn data(&self, address: u16) -> u8 {
        match address {
            0x20..=0x5F => self.io.regs[usize::from(address - 0x20)],
            _ => self.sram.0.get(usize::from(address)).copied().unwrap_or(0),
        }
    }
    fn set_pd2(&mut self, high: bool) {
        self.io.pd2 = high;
    }
}

fn main() {
    let opt = Options::from_args();
    let t0 = Instant::now();
    let bytes = opt.flash_bytes();
    let words = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|w| u16::from_le_bytes(*w))
        .collect();
    let mut core = AvrEmu {
        cpu: Cpu::new(Profile::avre_plus().with_program_counter_bits(16)),
        flash: Flash(words),
        sram: Sram([0; 0x900]),
        io: Io {
            regs: [0; 64],
            pd2: false,
        },
    };
    run(&mut core, &opt, t0);
}
