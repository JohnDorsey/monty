//! `MontyRepl::with_last_value_binding`: a snippet's value is kept in `_`, as at CPython's prompt.

use monty::{Dump, MontyRepl, ReplProgress, Session, SessionRef, dump};
use monty_types::{CompileOptions, ExtFunctionResult, MontyObject, NameLookupResult, PrintWriter, ResourceTracker};

fn plain() -> MontyRepl {
    MontyRepl::new("test.py", ResourceTracker::default(), CompileOptions::default())
}

fn binding() -> MontyRepl {
    plain().with_last_value_binding()
}

/// Feeds a snippet that needs nothing of the host (a name nobody defines is answered "undefined").
fn feed(repl: MontyRepl, code: &str) -> (MontyRepl, Result<MontyObject, String>) {
    let mut progress = repl.feed_start(code, vec![], PrintWriter::Disabled);
    loop {
        match progress {
            Ok(ReplProgress::Complete { repl, value }) => return (repl, Ok(value)),
            Ok(ReplProgress::NameLookup(lookup)) => {
                progress = lookup.resume(NameLookupResult::Undefined, PrintWriter::Disabled);
            }
            // a call of `host()` is answered 41
            Ok(ReplProgress::FunctionCall(call)) => {
                progress = call.resume(ExtFunctionResult::Return(MontyObject::int(41)), PrintWriter::Disabled);
            }
            Ok(_) => panic!("a pause the test does not serve"),
            Err(failed) => return (failed.repl, Err(failed.error.summary())),
        }
    }
}

/// Feeds the snippets in order and gives the last one's value.
fn run(mut repl: MontyRepl, snippets: &[&str]) -> Result<MontyObject, String> {
    let mut last = Ok(MontyObject::none());
    for code in snippets {
        let (next, value) = feed(repl, code);
        repl = next;
        last = value;
    }
    last
}

#[test]
fn without_the_binding_underscore_is_an_ordinary_undefined_name() {
    let error = run(plain(), &["5", "_"]).unwrap_err();
    assert_eq!(error, "NameError: name '_' is not defined");
}

#[test]
fn the_value_of_a_snippet_is_kept_in_underscore() {
    assert_eq!(run(binding(), &["40 + 2", "_"]).unwrap(), MontyObject::int(42));
    assert_eq!(run(binding(), &["7", "_ * 3", "_ + 1"]).unwrap(), MontyObject::int(22));
}

#[test]
fn before_any_value_underscore_is_undefined() {
    let error = run(binding(), &["_"]).unwrap_err();
    assert_eq!(error, "NameError: name '_' is not defined");
}

#[test]
fn none_and_statements_leave_underscore_as_it_was() {
    let snippets = ["5", "None", "print('x')", "y = 9", "def f(): return 1", "_"];
    assert_eq!(run(binding(), &snippets).unwrap(), MontyObject::int(5));
}

#[test]
fn a_snippet_that_raises_leaves_underscore_as_it_was() {
    let (repl, _) = feed(binding(), "5");
    let (repl, failed) = feed(repl, "1 / 0");
    assert!(failed.is_err());
    assert_eq!(feed(repl, "_").1.unwrap(), MontyObject::int(5));
}

#[test]
fn a_value_that_waited_for_the_host_is_kept_too() {
    assert_eq!(run(binding(), &["host() + 1", "_"]).unwrap(), MontyObject::int(42));
}

#[test]
fn the_values_own_repr_and_str_run_in_the_session() {
    let class = "class R:\n    def __repr__(self): return 'the repr'\n    def __str__(self): return 'the str'";
    assert_eq!(
        run(binding(), &[class, "R()", "(repr(_), str(_))"]).unwrap(),
        MontyObject::tuple([MontyObject::string("the repr"), MontyObject::string("the str")]),
    );
}

#[test]
fn the_kept_value_is_the_object_itself_not_a_copy() {
    let snippets = ["items = [1]", "items", "_.append(2)", "items"];
    assert_eq!(
        run(binding(), &snippets).unwrap(),
        MontyObject::list([MontyObject::int(1), MontyObject::int(2)]),
    );
}

#[test]
fn feed_run_keeps_it_too() {
    let mut repl = binding();
    repl.feed_run("6 * 7", vec![], PrintWriter::Disabled).unwrap();
    let value = repl.feed_run("_", vec![], PrintWriter::Disabled).unwrap();
    assert_eq!(value, MontyObject::int(42));
}

#[test]
fn the_binding_and_the_value_travel_in_a_dump() {
    let (repl, _) = feed(binding(), "'kept'");
    let bytes = dump("test.py", None, &[], SessionRef::Idle(&repl)).unwrap();
    let Session::Idle(restored) = Dump::load(&bytes).unwrap().state else {
        panic!("an idle session");
    };
    let (restored, value) = feed(*restored, "_");
    assert_eq!(value.unwrap(), MontyObject::string("kept"));
    // and it goes on keeping
    assert_eq!(run(restored, &["10", "_"]).unwrap(), MontyObject::int(10));
}

#[test]
fn a_question_asked_with_the_binding_off_leaves_underscore_alone() {
    let (mut repl, _) = feed(binding(), "[1, 2]");
    repl.set_last_value_binding(false);
    let (mut repl, asked) = feed(repl, "repr(_)");
    assert_eq!(asked.unwrap(), MontyObject::string("[1, 2]"));
    repl.set_last_value_binding(true);
    assert_eq!(
        feed(repl, "_").1.unwrap(),
        MontyObject::list([MontyObject::int(1), MontyObject::int(2)])
    );
}

#[test]
fn many_values_do_not_pile_up() {
    // each new value releases the one before: the session's size stays put
    let mut repl = binding();
    for _ in 0..3 {
        repl = feed(repl, "[0] * 10000").0;
    }
    let settled = repl.model_bytes();
    for _ in 0..20 {
        repl = feed(repl, "[0] * 10000").0;
    }
    assert!(
        repl.model_bytes() < settled + 10_000,
        "{} then {}",
        settled,
        repl.model_bytes()
    );
}
