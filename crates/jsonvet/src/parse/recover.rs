//! Reading on past the first syntax error, to report the syntax errors after it
//! (docs/decisions/0022-syntax-error-recovery.md).

use super::Parser;

impl<const SCAN: bool> Parser<'_, '_, SCAN> {
    /// Consume the failed document state. This does not resume parsing yet.
    ///
    /// Runs only on a syntax error, so it stays out of line, as the hint helpers do.
    #[cold]
    #[inline(never)]
    pub(super) fn recover(&mut self, _cap: usize) {
        // TODO(#364): resume from the failed state only if the cap allows another error.
        let _ = self.failed.take();
    }
}
