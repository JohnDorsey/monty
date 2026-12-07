//! `MontyRepl::set_runtime_compilation`: a host can say that a session compiles nothing while it runs, so that text the
//! code was handed can never become code: not by `eval()`, `exec()` or an annotation string.

use monty::{MontyRepl, ReplProgress};
use monty_types::{CompileOptions, MontyObject, NameLookupResult, PrintWriter, ResourceTracker};

fn plain() -> MontyRepl {
    MontyRepl::new("test.py", ResourceTracker::default(), CompileOptions::default())
}

fn refusing() -> MontyRepl {
    let mut repl = plain();
    repl.set_runtime_compilation(false);
    repl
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
            Ok(_) => panic!("a pause the test does not serve"),
            Err(failed) => return (failed.repl, Err(failed.error.summary())),
        }
    }
}

/// Every way a snippet has of turning a text into code.
const COMPILING: [&str; 6] = [
    "eval('1 + 1')",
    "exec('x = 1')",
    "def f(): return eval('2')\nf()",
    "g = eval\ng('3')",
    "def run(how, text): return how(text)\nrun(exec, 'y = 2')",
    "[eval(text) for text in ['4']]",
];

#[test]
fn nothing_is_compiled_while_code_runs_when_the_host_says_so() {
    for code in COMPILING {
        let (repl, refused) = feed(refusing(), code);
        let refused = refused.expect_err(code);
        assert!(refused.contains("turned off"), "{code}: {refused}");
        // the session is whole: what needs no compiling runs on
        assert_eq!(feed(repl, "6 * 7").1.unwrap(), MontyObject::int(42), "{code}");
        // and the same snippet runs where the host says nothing
        let allowed = feed(plain(), code).1;
        assert!(allowed.is_ok(), "{code}: {allowed:?}");
    }
}

#[test]
fn an_annotation_that_is_a_text_is_not_compiled_either() {
    let code = "import typing\ndef f(a: '1 + 1'): pass\ntyping.get_type_hints(f)";
    let refused = feed(refusing(), code).1.expect_err(code);
    assert!(refused.contains("turned off"), "{refused}");
}

#[test]
fn the_host_can_allow_it_again_and_ordinary_code_needs_none() {
    let (mut repl, refused) = feed(refusing(), "eval('1')");
    assert!(refused.is_err());
    repl.set_runtime_compilation(true);
    assert_eq!(feed(repl, "eval('1')").1.unwrap(), MontyObject::int(1));
    // what a script commonly uses that CPython builds by compiling text is not built so here
    let code = "import collections, dataclasses\n\
                P = collections.namedtuple('P', ['x'])\n\
                @dataclasses.dataclass\n\
                class Q:\n    y: int\n\
                P(1).x + Q(2).y";
    assert_eq!(feed(refusing(), code).1.unwrap(), MontyObject::int(3));
}
