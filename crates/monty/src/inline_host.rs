//! Answering a script's questions where the interpreter cannot suspend.

use std::{fmt, sync::Arc};

use monty_types::{CallArgs, ExtFunctionResult, MontyException, MontyUuid, NameLookupResult, PrintWriter};

/// Answers on the spot what a script asks of the host from inside the interpreter's own work: a sort key, the function
/// given to `map` or `filter`, a script's `__eq__` or `__repr__`. The interpreter is part way through native code there
/// and cannot suspend, so without one such a question fails (a call is `NotImplementedError`, an attribute of a host
/// object is reported as missing, and `hasattr()` answers `False`).
///
/// Set one with [`MontyRepl::set_inline_host`](crate::MontyRepl::set_inline_host). Everywhere else execution suspends as
/// it always does, so a host answers both ways and should answer them alike. Operating system calls, imports and futures
/// are not asked here.
///
/// An implementation is called on the thread that runs the script, while the script waits, and must not run code in the
/// session that asks. `Err` ends the snippet with that exception, uncatchably, as
/// [`ReplNameLookup::abort`](crate::ReplNameLookup::abort) does. `print` is the snippet's own writer, for a host that
/// passes output on before it acts.
pub trait InlineHost: Send + Sync {
    /// A name nothing in the session binds, or, with `object_id`, an attribute of a host object that did not come with
    /// it. As with [`ReplNameLookup::resume`](crate::ReplNameLookup::resume), a value found for a name stays bound to it.
    ///
    /// # Errors
    /// Ends the snippet uncatchably.
    fn look_up(
        &self,
        name: &str,
        object_id: Option<MontyUuid>,
        print: &mut PrintWriter<'_>,
    ) -> Result<NameLookupResult, MontyException>;

    /// A call of a host function, or of a method of a host object. [`ExtFunctionResult::Future`] and
    /// [`ExtFunctionResult::ModuleFile`] cannot be used here and raise `RuntimeError` in the script.
    ///
    /// # Errors
    /// Ends the snippet uncatchably.
    fn call(&self, call: InlineCall, print: &mut PrintWriter<'_>) -> Result<ExtFunctionResult, MontyException>;
}

/// A call put to an [`InlineHost`]: what a [`ReplFunctionCall`](crate::ReplFunctionCall) says of one that suspends.
#[derive(Debug)]
pub struct InlineCall {
    /// The name of the function or method being called.
    pub function_name: String,
    /// The arguments; the receiver of a method call is not among them.
    pub args: CallArgs,
    /// Uuid of the receiver of a method call; `None` for a host function.
    pub object_id: Option<MontyUuid>,
}

/// The [`InlineHost`] of a session, as its snippets carry it. Never part of a dump.
#[derive(Clone)]
pub(crate) struct InlineHostHandle(pub(crate) Arc<dyn InlineHost>);

impl fmt::Debug for InlineHostHandle {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("InlineHostHandle")
    }
}
