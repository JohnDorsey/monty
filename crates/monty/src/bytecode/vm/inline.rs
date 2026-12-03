//! Putting to the [`InlineHost`](crate::InlineHost) what a suspension would have put to the host, for the boundaries
//! that cannot suspend ([`CallResult::require_synchronous`] and
//! [`evaluate_function`](VM::evaluate_function)). Each answer is taken as the matching resume takes it.

use monty_types::{ExcType, ExtFunctionResult, InvalidInputError, MontyUuid};

use super::{CallResult, FrameExit, PendingLookupEffect, VM};
use crate::{
    args::ArgValues,
    exception_private::{ExcTypeExt, RunError, RunResult, SimpleException},
    heap::DropWithContext,
    inline_host::{InlineCall, InlineHostHandle},
    object_bridge::MontyObjectExt,
    run_progress::{ExtFunctionResultExt, LookupAnswer, LookupScope, looked_up},
    value::Value,
};

/// What became of a question put to the inline host.
pub(super) enum Inline<Answer, Question> {
    /// The host was asked: here is what came of it.
    Answered(Answer),
    /// There is no inline host, or this is not a question for one: the question again.
    NotAsked(Question),
}

impl VM<'_> {
    /// Answers `exit`, a suspension inside a frame that has to run to its end, and leaves the answer as a resume would:
    /// the value pushed, or the error to raise at the instruction that asked.
    pub(super) fn answer_exit_inline(&mut self, exit: FrameExit) -> Inline<RunResult<()>, FrameExit> {
        let Some(host) = self.env.inline_host.clone() else {
            return Inline::NotAsked(exit);
        };
        let answered = match exit {
            FrameExit::NameLookup {
                name_id,
                namespace_slot,
                is_global,
            } => {
                let name = self.interns.get_str(name_id).to_owned();
                let scope = LookupScope::Namespace {
                    namespace_slot,
                    is_global,
                };
                self.ask_lookup(&host, &name, None, &scope, None)
            }
            FrameExit::AttrLookup {
                name,
                class_name,
                object_id,
                type_object,
                effect,
            } => {
                let name = name.into_string(self.interns);
                let scope = LookupScope::Attr {
                    object_id,
                    class_name,
                    type_object,
                };
                self.ask_lookup(&host, &name, Some(object_id), &scope, effect)
            }
            FrameExit::ExternalCall {
                function_name, args, ..
            } => {
                let name = function_name.into_string(self.interns);
                self.ask_call(&host, &name, args, None)
            }
            FrameExit::MethodCall {
                method_name,
                args,
                object_id,
                ..
            } => {
                let name = method_name.into_string(self.interns);
                self.ask_call(&host, &name, args, Some(object_id))
            }
            other => return Inline::NotAsked(other),
        };
        Inline::Answered(answered.map(|value| self.push(value)))
    }

    /// Answers `result`, a call that ended in a question without installing a frame (the function given to `map` is
    /// itself the host's), with the value it gives.
    pub(super) fn answer_call_inline(&mut self, result: CallResult) -> Inline<RunResult<Value>, CallResult> {
        let Some(host) = self.env.inline_host.clone() else {
            return Inline::NotAsked(result);
        };
        match result {
            CallResult::External { name, args, .. } => {
                let name = name.into_string(self.interns);
                Inline::Answered(self.ask_call(&host, &name, args, None))
            }
            CallResult::MethodCall { name, args, object_id } => {
                let name = name.into_string(self.interns);
                Inline::Answered(self.ask_call(&host, &name, args, Some(object_id)))
            }
            CallResult::AttrLookup {
                name,
                class_name,
                object_id,
                type_object,
                effect,
            } => {
                let name = name.into_string(self.interns);
                let scope = LookupScope::Attr {
                    object_id,
                    class_name,
                    type_object,
                };
                Inline::Answered(self.ask_lookup(&host, &name, Some(object_id), &scope, effect))
            }
            other => Inline::NotAsked(other),
        }
    }

    fn ask_lookup(
        &mut self,
        host: &InlineHostHandle,
        name: &str,
        object_id: Option<MontyUuid>,
        scope: &LookupScope,
        effect: Option<PendingLookupEffect>,
    ) -> RunResult<Value> {
        match host.0.look_up(name, object_id, &mut self.print_writer) {
            Ok(result) => {
                let answer = LookupAnswer::new(result, self);
                looked_up(self, answer, effect, scope, name)
            }
            Err(stop) => {
                effect.drop_with(self);
                Err(RunError::uncatchable(stop))
            }
        }
    }

    fn ask_call(
        &mut self,
        host: &InlineHostHandle,
        function_name: &str,
        args: ArgValues,
        object_id: Option<MontyUuid>,
    ) -> RunResult<Value> {
        let call = InlineCall {
            function_name: function_name.to_owned(),
            args: args.into_call_args(self)?,
            object_id,
        };
        let answer = host
            .0
            .call(call, &mut self.print_writer)
            .map_err(RunError::uncatchable)?;
        match answer {
            // As `VM::resume` takes a returned value.
            ExtFunctionResult::Return(object) => object.to_value(self).map_err(|error| match error {
                InvalidInputError::Resource(error) => error.into(),
                other @ InvalidInputError::InvalidType(_) => {
                    SimpleException::new(ExcType::RuntimeError, Some(format!("invalid return type: {other}"))).into()
                }
            }),
            ExtFunctionResult::Error(exception) => Err(exception.into()),
            ExtFunctionResult::NotFound(name) => Err(ExtFunctionResult::not_found_exc(&name)),
            ExtFunctionResult::ModuleFile(_) => Err(ExcType::module_file_for_non_import()),
            ExtFunctionResult::Future(_) => Err(SimpleException::new(
                ExcType::RuntimeError,
                Some(format!("'{function_name}' cannot be answered with a future here")),
            )
            .into()),
        }
    }
}
