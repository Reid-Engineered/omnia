//! A3.3: prepare an atomic batch on a fork and commit once (AD2, AD4, AD5, D8).
use std::sync::Arc;

use omnia_doc::{Command, Doc, prefs::WiringPrefs};
use omnia_symbols::SymbolLibrary;

use crate::{
    AgentError,
    jobs::{CallContext, JobOutcome, StepJob, StepOutcome},
    ops,
    schema::{EditOp, Progress},
};

pub(crate) struct BatchJob {
    fork: Doc,
    operations: std::vec::IntoIter<EditOp>,
    commands: Vec<Command>,
    symbols: Arc<SymbolLibrary>,
    prefs: WiringPrefs,
    total: u64,
}

impl BatchJob {
    pub(crate) fn new(
        fork: Doc,
        operations: Vec<EditOp>,
        symbols: Arc<SymbolLibrary>,
        prefs: WiringPrefs,
    ) -> Self {
        let total = operations.len() as u64 + 1;
        Self {
            fork,
            commands: Vec::with_capacity(operations.len()),
            operations: operations.into_iter(),
            symbols,
            prefs,
            total,
        }
    }
}

impl StepJob for BatchJob {
    fn step(&mut self, cx: &mut CallContext<'_>) -> Result<StepOutcome, AgentError> {
        // The registry checks the shared token before and after each step, including commit.
        if let Some(op) = self.operations.next() {
            let command = ops::edit_command(self.commands.len(), &op, &self.symbols, &self.prefs)?;
            self.commands.push(command);
            cx.report(Progress::new(
                self.commands.len() as u64,
                Some(self.total),
                "steps",
            ));
            return Ok(StepOutcome::Continue);
        }
        // Validate the entire batch together: sequential per-op validation would change
        // document normalization semantics. This indivisible Doc::apply is not a latency gate.
        let command = Command::Batch(std::mem::take(&mut self.commands));
        self.fork.apply(command.clone())?;
        cx.report(Progress::new(self.total, Some(self.total), "steps"));
        Ok(StepOutcome::Finish(JobOutcome::Commit(command)))
    }
}
