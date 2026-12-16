//! Shared driver for the MC0.2 Rust probe harnesses.
//!
//! Each binary wraps one candidate in [`Core`]; [`run`] applies the same stepping, loopback,
//! injection and output rules to all of them (see ../README.md for the line format).

use std::time::Instant;

/// What a harness needs from a candidate core.
pub trait Core {
    /// Execute one instruction. `Err` carries the candidate's own fault text.
    fn step(&mut self) -> Result<(), String>;
    fn cycles(&self) -> u64;
    /// Program counter in words.
    fn pc(&self) -> u32;
    fn sp(&self) -> u32;
    fn sreg(&self) -> u8;
    fn reg(&self, index: u8) -> u8;
    /// A data-space byte (I/O registers at 0x20..0x5F) read without side effects.
    fn data(&self, address: u16) -> u8;
    /// Drive the PD2 pad from outside.
    fn set_pd2(&mut self, high: bool);
}

pub struct Options {
    pub image: Vec<u8>,
    pub limit: u64,
    pub loopback: bool,
    pub inject: Option<u64>,
    pub bench: bool,
}

impl Options {
    pub fn from_args() -> Self {
        let args: Vec<String> = std::env::args().skip(1).collect();
        let image = std::fs::read(&args[0]).expect("read image");
        let limit = args[1].parse().expect("cycle limit");
        let inject = args
            .iter()
            .position(|a| a == "--inject")
            .map(|i| args[i + 1].parse().expect("inject cycle"));
        Self {
            image,
            limit,
            loopback: args.iter().any(|a| a == "--loopback"),
            inject,
            bench: args.iter().any(|a| a == "--bench"),
        }
    }

    /// The image as a 32 KiB erased flash, little-endian bytes.
    pub fn flash_bytes(&self) -> Vec<u8> {
        let mut flash = vec![0xFF; 0x8000];
        flash[..self.image.len()].copy_from_slice(&self.image);
        flash
    }
}

fn pb5(core: &dyn Core) -> char {
    if core.data(0x24) & 0x20 == 0 {
        'Z'
    } else if core.data(0x25) & 0x20 != 0 {
        '1'
    } else {
        '0'
    }
}

/// Run the shared probe protocol on one core. `setup` is the construction time.
pub fn run(core: &mut dyn Core, opt: &Options, setup: Instant) {
    let quiet = opt.bench;
    let out = |s: String| {
        if !quiet {
            println!("{s}");
        }
    };
    let nonzero = (0..32).filter(|&i| core.reg(i) != 0).count();
    out(format!(
        r#"{{"kind":"init","pc":{},"sp":{},"sreg":{},"cycles":{},"regs_nonzero":{}}}"#,
        core.pc(),
        core.sp(),
        core.sreg(),
        core.cycles(),
        nonzero
    ));
    let mut state = pb5(core);
    out(format!(
        r#"{{"kind":"edge","cycle":{},"pin":"PB5","state":"{state}"}}"#,
        core.cycles()
    ));
    let (mut injected, mut edges, mut instructions) = (false, 0u64, 0u64);
    let mut stop = "budget";
    let t1 = Instant::now();
    let setup_ns = (t1 - setup).as_nanos();
    while core.cycles() < opt.limit {
        if let Some(at) = opt.inject
            && !injected
            && core.cycles() >= at
        {
            core.set_pd2(true);
            injected = true;
            out(format!(
                r#"{{"kind":"inject","cycle":{},"pin":"PD2","state":"1"}}"#,
                core.cycles()
            ));
        }
        let (pc, before) = (core.pc(), core.cycles());
        if let Err(detail) = core.step() {
            out(format!(
                r#"{{"kind":"trap","cycle":{},"pc":{pc},"detail":{:?}}}"#,
                core.cycles(),
                detail
            ));
            stop = "trap";
            break;
        }
        instructions += 1;
        if core.cycles() == before {
            out(format!(
                r#"{{"kind":"trap","cycle":{before},"pc":{pc},"detail":"no cycles retired"}}"#
            ));
            stop = "stalled";
            break;
        }
        let now = pb5(core);
        if now != state {
            state = now;
            edges += 1;
            out(format!(
                r#"{{"kind":"edge","cycle":{},"pin":"PB5","state":"{state}"}}"#,
                core.cycles()
            ));
            if opt.loopback {
                core.set_pd2(state == '1');
            }
        }
    }
    let run_ns = t1.elapsed().as_nanos();
    if opt.bench {
        println!(
            r#"{{"kind":"bench","cycles":{},"instructions":{instructions},"edges":{edges},"setup_ns":{setup_ns},"run_ns":{run_ns}}}"#,
            core.cycles()
        );
        return;
    }
    let regs: Vec<String> = (16..=23)
        .map(|i| format!(r#""r{i}":{}"#, core.reg(i)))
        .collect();
    println!(
        r#"{{"kind":"end","cycle":{},"pc":{},"sp":{},"sreg":{},"instructions":{instructions},"clkpr":{},"stop":"{stop}","regs":{{{}}}}}"#,
        core.cycles(),
        core.pc(),
        core.sp(),
        core.sreg(),
        core.data(0x61),
        regs.join(",")
    );
}
