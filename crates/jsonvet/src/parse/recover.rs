//! Reading on past the first syntax error, to report the syntax errors after it
//! (docs/decisions/0022-syntax-error-recovery.md).

use super::Parser;

impl<const SCAN: bool> Parser<'_, '_, SCAN> {
    /// Read on past the syntax error just reported, from where the document loop failed, until
    /// the file holds `cap` syntax errors. Only syntax errors are reported from here.
    ///
    /// Runs only on a syntax error, so it stays out of line, as the hint helpers do.
    #[cold]
    #[inline(never)]
    pub(super) fn recover(&mut self, cap: usize) {
        let Some((state, value_end)) = self.failed.take() else {
            return;
        };
        if cap > 1 {
            // TODO(#364): resume with `document_from(state)` past the error at `value_end`.
            let _ = (state, value_end);
        }
    }
}
