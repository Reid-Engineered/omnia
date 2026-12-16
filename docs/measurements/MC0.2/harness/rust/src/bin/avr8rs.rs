//! MC0.2 harness for avr8rs 0.1.1 through its `Board::uno` host API (ATmega328P profile).
use avr8rs::{Board, Runtime, native_backend};
use omnia_mc02_probes::{Core, Options, run};
use std::cell::RefCell;
use std::rc::Rc;
use std::time::Instant;

struct Avr8rs {
    backend: Rc<dyn avr8rs::Backend>,
    runtime: RefCell<Runtime>,
    board: Board,
    steps: u64,
}

impl Core for Avr8rs {
    fn step(&mut self) -> Result<(), String> {
        if self.steps > 0 && self.steps.is_multiple_of(Board::BUDGET_REFILL_CYCLES) {
            self.runtime.borrow_mut().reset_budget();
        }
        self.steps += 1;
        let backend = self.backend.clone();
        let mut rt = self.runtime.borrow_mut();
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.board.step(&*backend, &mut rt)
        }))
        .map_err(|e| {
            e.downcast_ref::<String>()
                .cloned()
                .or_else(|| e.downcast_ref::<&str>().map(|s| s.to_string()))
                .unwrap_or_else(|| "panic".into())
        })
    }
    fn cycles(&self) -> u64 {
        self.board.cycles(&*self.backend) as u64
    }
    fn pc(&self) -> u32 {
        self.backend.get(self.board.cpu_handle, "pc").number() as u32
    }
    fn sp(&self) -> u32 {
        u32::from(self.data(0x5D)) | (u32::from(self.data(0x5E)) << 8)
    }
    fn sreg(&self) -> u8 {
        self.data(0x5F)
    }
    fn reg(&self, index: u8) -> u8 {
        self.data(u16::from(index))
    }
    fn data(&self, address: u16) -> u8 {
        self.board.read_data(&*self.backend, usize::from(address))
    }
    fn set_pd2(&mut self, high: bool) {
        let backend = self.backend.clone();
        let mut rt = self.runtime.borrow_mut();
        self.board
            .set_input(&*backend, &mut rt, self.board.portd, 2, high);
    }
}

fn main() {
    let opt = Options::from_args();
    let t0 = Instant::now();
    let backend = native_backend();
    let mut runtime = Runtime::new(backend.clone());
    let board = Board::uno(&*backend, &mut runtime, opt.flash_bytes());
    for pin in 0..8 {
        board.set_input(&*backend, &mut runtime, board.portd, pin, false);
    }
    let mut core = Avr8rs {
        backend,
        runtime: RefCell::new(runtime),
        board,
        steps: 0,
    };
    run(&mut core, &opt, t0);
}
