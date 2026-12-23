//! Following a long translation from outside: how far it is, and stopping it.

use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering::Relaxed};

/// Instructions of a native circuit, at most: about 1 GB of text and tables.
pub const MAX_NATIVE: usize = 16_000_000;

/// What a translation is doing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Stage {
    /// Down to gates on one and two qubits.
    Lowering,
    /// Which physical qubits, and how the program moves on them.
    Placing,
    /// Writing the native circuit, in several ways.
    Writing,
    /// Running the result here.
    Simulating,
}

/// Shared between who translates and who waits. The translator looks at
/// `stop` every few thousand operations.
pub struct Watch {
    pub stop: AtomicBool,
    /// Instructions with which a native circuit is given up.
    pub room: usize,
    stage: AtomicU8,
    /// Pieces of the stage (placements, ways to write it) finished, and in all.
    done: AtomicU64,
    total: AtomicU64,
    /// The same in operations, which move while a long piece is under way.
    worked: AtomicU64,
    work: AtomicU64,
}

/// Where a [`Watch`] is at one moment.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Progress {
    pub stage: Stage,
    pub done: u64,
    pub total: u64,
    /// Between 0 and 1, when it is known.
    pub fraction: Option<f64>,
}

/// The error of a translation that was stopped.
pub const STOPPED: &str = "The translation was stopped.";

impl Default for Watch {
    fn default() -> Self {
        let zero = AtomicU64::default;
        Watch { stop: AtomicBool::new(false), room: MAX_NATIVE, stage: AtomicU8::new(0), done: zero(), total: zero(), worked: zero(), work: zero() }
    }
}

impl Watch {
    /// An error if a native circuit of so many instructions is too long.
    pub fn fits(&self, instructions: usize) -> Result<(), String> {
        if instructions <= self.room {
            return Ok(());
        }
        Err(format!("The native circuit passes {} instructions, the most that this translator writes: more would not fit in the memory of this computer. Use smaller data.", self.room))
    }
    /// A stage begins, with `total` pieces and `work` operations in all (0: not known).
    pub fn begin(&self, stage: Stage, total: u64, work: u64) {
        for (what, value) in [(&self.done, 0), (&self.total, total), (&self.worked, 0), (&self.work, work)] {
            what.store(value, Relaxed);
        }
        self.stage.store(stage as u8, Relaxed);
    }
    /// One more piece is finished.
    pub fn finish_one(&self) {
        self.done.fetch_add(1, Relaxed);
    }
    /// So many operations more; an error if it has to stop.
    pub fn advance(&self, operations: u64) -> Result<(), String> {
        self.worked.fetch_add(operations, Relaxed);
        self.check()
    }
    pub fn stopped(&self) -> bool {
        self.stop.load(Relaxed)
    }
    pub fn check(&self) -> Result<(), String> {
        if self.stopped() { Err(STOPPED.into()) } else { Ok(()) }
    }
    pub fn progress(&self) -> Progress {
        let (done, total) = (self.done.load(Relaxed), self.total.load(Relaxed));
        let (worked, work) = (self.worked.load(Relaxed), self.work.load(Relaxed));
        let part = |a: u64, b: u64| (b > 0).then(|| (a as f64 / b as f64).min(1.0));
        let stage = [Stage::Lowering, Stage::Placing, Stage::Writing, Stage::Simulating][self.stage.load(Relaxed) as usize % 4];
        Progress { stage, done: done.min(total), total, fraction: part(worked, work).or_else(|| part(done, total)) }
    }
}
