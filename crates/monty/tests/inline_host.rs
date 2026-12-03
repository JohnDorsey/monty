//! `MontyRepl::set_inline_host`: what a script asks of the host from inside the interpreter's own work, where execution
//! cannot suspend (a sort key, the function given to `map`, a special method), is answered on the spot.

use std::sync::{Arc, Mutex};

use monty::{Dump, InlineCall, InlineHost, MontyRepl, ReplProgress, Session, SessionRef, dump};
use monty_types::{
    CompileOptions, ExcType, ExtFunctionResult, MontyException, MontyObject, MontyUuid, NameLookupResult, PrintWriter,
    ResourceTracker,
};

/// A host with objects that have a `nickname`, a global `answer`, and a few functions. It writes down what it is asked.
#[derive(Default)]
struct Host {
    asked: Mutex<Vec<String>>,
}

/// The number an object of the host was made with.
fn number(id: MontyUuid) -> u128 {
    u128::from_be_bytes(*id.as_bytes())
}

fn text(value: &str) -> MontyObject {
    MontyObject::string(value)
}

fn exception(kind: ExcType, message: &str) -> MontyException {
    MontyException::new(kind, Some(message.to_owned()))
}

impl InlineHost for Host {
    fn look_up(
        &self,
        name: &str,
        object_id: Option<MontyUuid>,
        _print: &mut PrintWriter<'_>,
    ) -> Result<NameLookupResult, MontyException> {
        let object = object_id.map(number);
        self.asked.lock().unwrap().push(format!("look up {name} {object:?}"));
        Ok(match (name, object) {
            ("nickname", Some(id)) => NameLookupResult::Value(text(&format!("n{id}"))),
            ("forbidden", Some(_)) => NameLookupResult::Error(exception(ExcType::PermissionError, "not yours")),
            ("stop", _) => return Err(exception(ExcType::RuntimeError, "stopped by the host")),
            ("answer", None) => NameLookupResult::Value(MontyObject::int(42)),
            _ => NameLookupResult::Undefined,
        })
    }

    fn call(&self, call: InlineCall, print: &mut PrintWriter<'_>) -> Result<ExtFunctionResult, MontyException> {
        let object = call.object_id.map(number);
        let first = call.args.args().next().map(|argument| argument.to_owned());
        let heard = match print {
            PrintWriter::CollectString(printed, _) => printed.clone(),
            _ => String::new(),
        };
        self.asked
            .lock()
            .unwrap()
            .push(format!("call {} {object:?} {heard:?}", call.function_name));
        Ok(match call.function_name.as_str() {
            "negate" => ExtFunctionResult::Return(MontyObject::int(
                -first.and_then(|value| value.as_ref().as_int()).unwrap(),
            )),
            "greet" | "shout" => ExtFunctionResult::Return(text(&format!(
                "hi {}",
                first
                    .and_then(|value| value.as_ref().as_str().map(str::to_owned))
                    .unwrap()
            ))),
            "refuse" | "refusal" => ExtFunctionResult::Error(exception(ExcType::ValueError, "no")),
            "gone" => ExtFunctionResult::NotFound("gone".to_owned()),
            "later" => ExtFunctionResult::Future(0),
            "halt" | "halting" => return Err(exception(ExcType::RuntimeError, "halted by the host")),
            _ => ExtFunctionResult::Return(MontyObject::none()),
        })
    }
}

fn object(id: u128) -> MontyObject {
    MontyObject::class_instance(
        MontyObject::class_type("Thing", MontyUuid::from_u128(1000), true, true, []),
        MontyUuid::from_u128(id),
        [],
    )
}

fn plain() -> MontyRepl {
    MontyRepl::new("test.py", ResourceTracker::default(), CompileOptions::default())
}

/// A session with an inline host, in which `a` and `b` are two of its objects and `shout`, `refusal` and `halting` three
/// of its functions.
fn hosted() -> (MontyRepl, Arc<Host>) {
    let host = Arc::new(Host::default());
    let mut repl = plain();
    repl.set_inline_host(Some(host.clone()));
    let mut inputs = vec![("a".to_owned(), object(1)), ("b".to_owned(), object(2))];
    for name in ["shout", "refusal", "halting"] {
        inputs.push((name.to_owned(), MontyObject::function(name, None)));
    }
    repl.feed_run("pass", inputs, PrintWriter::Disabled).unwrap();
    (repl, host)
}

/// The `repr` of what the snippet gives, or the last line of its error. Nothing in it may suspend.
fn given(repl: &mut MontyRepl, code: &str) -> String {
    match repl.feed_run(code, Vec::<(String, MontyObject)>::new(), PrintWriter::Disabled) {
        Ok(value) => value.py_repr(),
        Err(error) => error.to_string().lines().last().unwrap().to_owned(),
    }
}

fn asked(host: &Host) -> Vec<String> {
    host.asked.lock().unwrap().clone()
}

#[test]
fn a_sort_key_and_the_function_given_to_map_read_a_host_object() {
    let (mut repl, host) = hosted();
    assert_eq!(
        given(
            &mut repl,
            "list(map(lambda o: o.nickname, sorted([b, a], key=lambda o: o.nickname)))"
        ),
        "['n1', 'n2']"
    );
    assert_eq!(asked(&host).len(), 4);
}

#[test]
fn a_method_of_a_host_object_is_called_there() {
    let (mut repl, host) = hosted();
    assert_eq!(given(&mut repl, "list(map(lambda w: a.greet(w), ['x']))"), "['hi x']");
    assert_eq!(asked(&host), ["call greet Some(1) \"\""]);
}

/// A call that is a question without a frame of Python around it: of a host function, and of a host class.
#[test]
fn a_host_function_or_class_can_be_the_function_itself() {
    let (mut repl, host) = hosted();
    assert_eq!(given(&mut repl, "list(map(shout, ['y', 'z']))"), "['hi y', 'hi z']");
    assert_eq!(given(&mut repl, "list(map(type(a), [5]))"), "[None]");
    assert_eq!(asked(&host).last().unwrap(), "call __call__ Some(1000) \"\"");
}

#[test]
fn a_host_function_is_called_there() {
    let (mut repl, host) = hosted();
    assert_eq!(
        given(&mut repl, "sorted([1, 3, 2], key=lambda n: negate(n))"),
        "[3, 2, 1]"
    );
    assert_eq!(asked(&host).len(), 3);
}

#[test]
fn a_name_looked_up_there_stays_bound() {
    let (mut repl, host) = hosted();
    assert_eq!(given(&mut repl, "list(map(lambda n: answer + n, [1, 2]))"), "[43, 44]");
    assert_eq!(given(&mut repl, "answer"), "42");
    assert_eq!(asked(&host), ["look up answer None"]);
}

#[test]
fn special_methods_ask_the_host() {
    let (mut repl, _) = hosted();
    given(
        &mut repl,
        "class Seen:\n    def __repr__(self):\n        return a.nickname\n    def __eq__(self, other):\n        return b.nickname == other\n    def __bool__(self):\n        return answer == 42",
    );
    assert_eq!(given(&mut repl, "repr(Seen())"), "'n1'");
    assert_eq!(given(&mut repl, "Seen() == 'n2'"), "True");
    assert_eq!(given(&mut repl, "bool(Seen())"), "True");
}

#[test]
fn hasattr_and_getattr_ask_too_in_a_frame_or_as_the_function_itself() {
    let (mut repl, _) = hosted();
    for code in [
        "list(map(lambda o: (hasattr(o, 'nickname'), hasattr(o, 'other'), getattr(o, 'other', 3)), [a]))",
        "list(zip(map(hasattr, [a], ['nickname']), map(hasattr, [a], ['other']), map(getattr, [a], ['other'], [3])))",
    ] {
        assert_eq!(given(&mut repl, code), "[(True, False, 3)]", "{code}");
    }
    assert_eq!(given(&mut repl, "list(map(getattr, [a], ['nickname']))"), "['n1']");
}

#[test]
fn what_the_host_does_not_have_is_missing() {
    let (mut repl, _) = hosted();
    assert_eq!(
        given(&mut repl, "list(map(lambda o: o.other, [a]))"),
        "AttributeError: 'Thing' object has no attribute 'other'"
    );
    assert_eq!(
        given(&mut repl, "list(map(lambda o: nobody, [a]))"),
        "NameError: name 'nobody' is not defined"
    );
    assert_eq!(
        given(&mut repl, "list(map(lambda o: gone(), [a]))"),
        "NameError: name 'gone' is not defined"
    );
}

#[test]
fn an_exception_of_the_hosts_can_be_caught_where_it_is_raised() {
    let (mut repl, _) = hosted();
    given(
        &mut repl,
        "def tried(f):\n    def run(o):\n        try:\n            return f(o)\n        except (PermissionError, ValueError) as error:\n            return str(error)\n    return run",
    );
    assert_eq!(
        given(&mut repl, "list(map(tried(lambda o: o.forbidden), [a]))"),
        "['not yours']"
    );
    assert_eq!(given(&mut repl, "list(map(tried(lambda o: refuse()), [a]))"), "['no']");
    assert_eq!(
        given(&mut repl, "list(map(lambda o: o.forbidden, [a]))"),
        "PermissionError: not yours"
    );
    assert_eq!(given(&mut repl, "list(map(refusal, [1]))"), "ValueError: no");
}

#[test]
fn what_the_host_stops_cannot_be_caught_and_the_session_goes_on() {
    let (mut repl, _) = hosted();
    for (code, error) in [
        ("list(map(lambda o: o.stop, [a]))", "RuntimeError: stopped by the host"),
        ("list(map(lambda o: halt(), [a]))", "RuntimeError: halted by the host"),
        ("list(map(halting, [1]))", "RuntimeError: halted by the host"),
    ] {
        let tried = format!("try:\n    {code}\nexcept BaseException:\n    pass");
        assert_eq!(given(&mut repl, &tried), error, "{code}");
    }
    assert_eq!(given(&mut repl, "sorted([2, 1])"), "[1, 2]");
}

#[test]
fn a_future_cannot_answer_there() {
    let (mut repl, _) = hosted();
    assert_eq!(
        given(&mut repl, "list(map(lambda o: later(), [a]))"),
        "RuntimeError: 'later' cannot be answered with a future here"
    );
}

#[test]
fn the_host_is_handed_what_was_printed_before_it_is_called() {
    let (mut repl, host) = hosted();
    let mut printed = String::new();
    repl.feed_run(
        "def say(o):\n    print('about', o)\n    return a.greet(o)\nlist(map(say, ['x']))",
        Vec::<(String, MontyObject)>::new(),
        PrintWriter::CollectString(&mut printed, None),
    )
    .unwrap();
    assert_eq!(asked(&host), ["call greet Some(1) \"about x\\n\""]);
}

/// Without one, as before the fork had it.
#[test]
fn without_an_inline_host_such_questions_fail() {
    let (mut repl, _) = hosted();
    repl.set_inline_host(None);
    assert_eq!(
        given(&mut repl, "list(map(lambda o: o.nickname, [a]))"),
        "AttributeError: 'Thing' object has no attribute 'nickname'"
    );
    assert_eq!(
        given(&mut repl, "list(map(lambda o: hasattr(o, 'nickname'), [a]))"),
        "[False]"
    );
    assert_eq!(
        given(&mut repl, "list(map(lambda o: negate(1), [a]))"),
        "NotImplementedError: external function 'negate' cannot suspend in this synchronous context"
    );
}

#[test]
fn a_snippet_that_suspends_keeps_its_inline_host_when_resumed() {
    let (repl, _) = hosted();
    let progress = repl
        .feed_start(
            "x = top()\nlist(map(lambda o: o.nickname + x, [a]))",
            Vec::<(String, MontyObject)>::new(),
            PrintWriter::Disabled,
        )
        .unwrap();
    let ReplProgress::FunctionCall(call) = progress else {
        panic!("a call outside any such place suspends as ever");
    };
    assert_eq!(call.function_name, "top");
    let done = call.resume(text("!"), PrintWriter::Disabled).unwrap();
    let ReplProgress::Complete { value, .. } = done else {
        panic!("the rest needs no suspension");
    };
    assert_eq!(value.py_repr(), "['n1!']");
}

#[test]
fn a_dump_leaves_the_inline_host_out() {
    let (repl, _) = hosted();
    let bytes = dump("test.py", None, &[], SessionRef::Idle(&repl)).unwrap();
    let Session::Idle(mut loaded) = Dump::load(&bytes).unwrap().state else {
        panic!("a repl dump loads a repl");
    };
    assert_eq!(
        given(&mut loaded, "list(map(lambda o: o.nickname, [a]))"),
        "AttributeError: 'Thing' object has no attribute 'nickname'"
    );
}
