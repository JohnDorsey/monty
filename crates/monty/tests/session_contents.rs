//! `MontyRepl::global_contents`: what each global of a session holds, for a host that keeps a session as source text and
//! plain values and builds it again in a fresh one.

use monty::{Dump, GlobalContent, MontyRepl, ReplProgress, Session, SessionRef, dump};
use monty_types::{CompileOptions, MontyObject, MontyUuid, NameLookupResult, PrintWriter, ResourceTracker};

const ROOM: usize = 64 * 1024;

fn plain() -> MontyRepl {
    MontyRepl::new("test.py", ResourceTracker::default(), CompileOptions::default())
}

/// Feeds a snippet that needs nothing of the host (a name nobody defines is answered "undefined"), whether or not it
/// raises.
fn feed(repl: MontyRepl, code: &str) -> MontyRepl {
    let mut progress = repl.feed_start(code, vec![], PrintWriter::Disabled);
    loop {
        match progress {
            Ok(ReplProgress::Complete { repl, .. }) => return repl,
            Ok(ReplProgress::NameLookup(lookup)) => {
                progress = lookup.resume(NameLookupResult::Undefined, PrintWriter::Disabled);
            }
            Ok(_) => panic!("a pause the test does not serve"),
            Err(failed) => return failed.repl,
        }
    }
}

fn session(snippets: &[&str]) -> MontyRepl {
    snippets.iter().fold(plain(), |repl, code| feed(repl, code))
}

fn content(repl: &MontyRepl, name: &str) -> GlobalContent {
    repl.global_contents(ROOM)
        .into_iter()
        .find(|global| global.name == name)
        .unwrap_or_else(|| panic!("no global {name}"))
        .content
}

fn source(repl: &MontyRepl, name: &str) -> String {
    match content(repl, name) {
        GlobalContent::Source(source) => source,
        other => panic!("{name} is {other:?}"),
    }
}

fn data(repl: &MontyRepl, name: &str) -> String {
    match content(repl, name) {
        GlobalContent::Data(value) => value.py_repr(),
        other => panic!("{name} is {other:?}"),
    }
}

fn other(repl: &MontyRepl, name: &str) -> String {
    match content(repl, name) {
        GlobalContent::Other(kind) => kind,
        other => panic!("{name} is {other:?}"),
    }
}

/// Builds a fresh session from what another holds, as a host would: data as inputs, then the sources, in order.
fn rebuilt(repl: &MontyRepl) -> MontyRepl {
    let mut values = Vec::new();
    let mut sources = Vec::new();
    for global in repl.global_contents(ROOM) {
        match global.content {
            GlobalContent::Data(value) => values.push((global.name, value)),
            GlobalContent::Source(source) => sources.push(source),
            _ => {}
        }
    }
    let mut fresh = plain();
    fresh
        .feed_run("None", values, PrintWriter::Disabled)
        .expect("plain data goes in");
    sources.iter().fold(fresh, |repl, code| feed(repl, code))
}

fn value_of(mut repl: MontyRepl, code: &str) -> String {
    repl.feed_run(code, vec![], PrintWriter::Disabled)
        .unwrap_or_else(|error| panic!("{code}: {}", error.summary()))
        .py_repr()
}

/// An object the host made: class `name` (`class_number` tells its class from another), instance `instance_number`, and what
/// it carries.
fn host_object(name: &str, class_number: u8, instance_number: u8, carries: &[(&str, MontyObject)]) -> MontyObject {
    let class = MontyObject::class_type(name, MontyUuid::from_bytes([class_number; 16]), true, false, []);
    MontyObject::class_instance(
        class,
        MontyUuid::from_bytes([instance_number; 16]),
        carries
            .iter()
            .map(|(attribute, value)| (MontyObject::string(*attribute), value.clone())),
    )
}

/// A session that holds the objects the host handed in, under their names.
fn holding(objects: Vec<(&str, MontyObject)>) -> MontyRepl {
    let mut repl = plain();
    let inputs: Vec<_> = objects
        .into_iter()
        .map(|(name, object)| (name.to_owned(), object))
        .collect();
    repl.feed_run("None", inputs, PrintWriter::Disabled)
        .expect("the host hands objects in");
    repl
}

#[test]
fn an_object_the_host_made_is_data_given_as_it_was_handed_in() {
    let who = host_object(
        "Player",
        3,
        9,
        &[("key", MontyObject::string("abc")), ("number", MontyObject::int(7))],
    );
    let repl = holding(vec![("who", who)]);
    let GlobalContent::Data(given) = content(&repl, "who") else {
        panic!("a host object is data: {:?}", content(&repl, "who"));
    };
    // (put back by the host in a session of its own, it is the same object)
    let fresh = holding(vec![("who", given)]);
    assert_eq!(
        value_of(fresh, "(type(who).__name__, who.key, who.number)"),
        "('Player', 'abc', 7)"
    );
}

#[test]
fn what_is_put_back_equals_what_was_there_and_nothing_else() {
    let repl = holding(vec![
        (
            "who",
            host_object("Player", 3, 9, &[("key", MontyObject::string("abc"))]),
        ),
        (
            "same",
            host_object("Player", 3, 9, &[("key", MontyObject::string("abc"))]),
        ),
        (
            "another",
            host_object("Player", 3, 8, &[("key", MontyObject::string("abd"))]),
        ),
        (
            "ship",
            host_object("Ship", 4, 9, &[("key", MontyObject::string("abc"))]),
        ),
    ]);
    let again = rebuilt(&repl);
    assert_eq!(
        value_of(again, "(who == same, who == another, who == ship, ship == ship)"),
        "(True, False, False, True)"
    );
}

#[test]
fn data_that_holds_such_an_object_is_data_and_one_object_of_the_scripts_own_is_not() {
    let repl = session(&[
        "class Mine:
    pass",
        "mine = Mine()",
        "boxed = [mine]",
    ]);
    assert_eq!(other(&repl, "mine"), "Mine");
    assert_eq!(other(&repl, "boxed"), "list");
    let mut repl = holding(vec![(
        "who",
        host_object("Player", 3, 9, &[("key", MontyObject::string("abc"))]),
    )]);
    repl.feed_run("group = [who, {'first': who}, (who, 2)]", vec![], PrintWriter::Disabled)
        .expect("a script collects them");
    assert!(
        matches!(content(&repl, "group"), GlobalContent::Data(_)),
        "{:?}",
        content(&repl, "group")
    );
    let fresh = rebuilt(&repl);
    assert_eq!(
        value_of(
            fresh,
            "[group[0].key, group[1]['first'].key, group[2][1], group[0] == who]"
        ),
        "['abc', 'abc', 2, True]"
    );
}

#[test]
fn an_object_that_a_script_gave_an_attribute_that_is_no_data_is_not_given() {
    let mut repl = holding(vec![(
        "who",
        host_object("Player", 3, 9, &[("key", MontyObject::string("abc"))]),
    )]);
    repl.feed_run("who.carried = lambda: 1", vec![], PrintWriter::Disabled)
        .expect("a host object takes an attribute in the interpreter's own copy unless the host forbids it");
    assert_eq!(other(&repl, "who"), "Player");
}

#[test]
fn plain_data_is_given_as_it_is() {
    let literals = [
        "None",
        "True",
        "7",
        "-9223372036854775808",
        "123456789012345678901234567890",
        "2.5",
        "-0.0",
        "'a'",
        "'a text too long to be kept inside the value itself'",
        "b'\\x00bytes'",
        "[]",
        "[1, [2, 'three'], (4,)]",
        "()",
        "{}",
        "{'a': [1], 2: {'b': None}, (3, 4): 5}",
        "{1, 2, 3}",
        "set()",
        "frozenset({1, 2})",
    ];
    for literal in literals {
        let repl = session(&[&format!("x = {literal}")]);
        assert_eq!(data(&repl, "x"), literal, "{literal}");
        assert_eq!(value_of(rebuilt(&repl), "x"), literal, "{literal}");
    }
}

#[test]
fn data_made_while_running_is_data_too() {
    let repl = session(&["x = [str(n) * 2 for n in range(3)]", "y = 10 ** 30", "z = bytes(2)"]);
    assert_eq!(data(&repl, "x"), "['00', '11', '22']");
    assert_eq!(data(&repl, "y"), "1000000000000000000000000000000");
    assert_eq!(data(&repl, "z"), "b'\\x00\\x00'");
}

#[test]
fn every_bound_global_is_listed_in_the_order_first_bound_and_no_other() {
    // a name only asked for, and one whose line failed before binding it, hold nothing
    let repl = session(&["b = 1", "c = 3", "missing", "unbound = 1 / 0", "b = 4"]);
    let names: Vec<String> = repl
        .global_contents(ROOM)
        .into_iter()
        .map(|global| global.name)
        .collect();
    assert_eq!(names, ["b", "c"]);
}

#[test]
fn a_function_is_the_statement_that_defined_it() {
    let repl = session(&["def double(x): return x * 2", "y = 1"]);
    assert_eq!(source(&repl, "double"), "def double(x): return x * 2");
    assert_eq!(value_of(rebuilt(&repl), "double(21)"), "42");
}

#[test]
fn the_statement_is_found_among_others_of_its_snippet() {
    let repl = session(&["before = 1\ndef f():\n    # said\n    return before\n\n\nafter = 2"]);
    assert_eq!(source(&repl, "f"), "def f():\n    # said\n    return before");
    assert_eq!(value_of(rebuilt(&repl), "f()"), "1");
}

#[test]
fn the_latest_definition_is_the_one_given() {
    let repl = session(&["def f(): return 1", "def f(): return 2"]);
    assert_eq!(source(&repl, "f"), "def f(): return 2");
    let repl = session(&["def f(): return 1\ndef f(): return 3"]);
    assert_eq!(source(&repl, "f"), "def f(): return 3");
    // one whose line failed before reaching it is not it
    let repl = session(&["def f(): return 1", "1 / 0\ndef f(): return 2"]);
    assert_eq!(source(&repl, "f"), "def f(): return 1");
}

#[test]
fn defaults_and_annotations_and_async_come_with_the_statement() {
    let repl = session(&[
        "n = 5",
        "def f(a, b=n, *c: int, **d) -> int: return a + b",
        "async def g(): return 1",
    ]);
    assert_eq!(source(&repl, "f"), "def f(a, b=n, *c: int, **d) -> int: return a + b");
    assert_eq!(source(&repl, "g"), "async def g(): return 1");
    assert_eq!(value_of(rebuilt(&repl), "f(1)"), "6");
}

#[test]
fn decorators_come_with_the_statement_when_they_give_back_what_they_were_given() {
    let repl = session(&[
        "def keep(f): return f",
        "@keep\ndef f(): return 1",
        "@keep\nclass C: pass",
    ]);
    assert_eq!(source(&repl, "f"), "@keep\ndef f(): return 1");
    assert_eq!(source(&repl, "C"), "@keep\nclass C: pass");
    // one that gives something else back leaves nothing to say it by
    let repl = session(&[
        "def wrap(f):\n    def inner(): return f()\n    return inner",
        "@wrap\ndef f(): return 1",
    ]);
    assert_eq!(other(&repl, "f"), "function");
}

#[test]
fn a_class_is_the_statement_that_defined_it() {
    let repl = session(&[
        "class Empty: pass",
        "class Point:\n    scale = 3\n    def __init__(self, x):\n        self.x = x\n    def big(self):\n        return self.x * self.scale",
        "class Higher(Point): scale = 10",
    ]);
    assert_eq!(source(&repl, "Empty"), "class Empty: pass");
    assert_eq!(source(&repl, "Higher"), "class Higher(Point): scale = 10");
    assert_eq!(value_of(rebuilt(&repl), "Higher(2).big()"), "20");
    let repl = session(&["class C: a = 1", "class C: a = 2"]);
    assert_eq!(source(&repl, "C"), "class C: a = 2");
    let repl = session(&["class C: a = 1", "class C: a = 1 / 0"]);
    assert_eq!(source(&repl, "C"), "class C: a = 1");
}

#[test]
fn what_no_statement_at_the_top_of_a_snippet_made_is_not_given_as_one() {
    let repl = session(&[
        "f = lambda: 1",
        "def outer():\n    def inner(): return 1\n    return inner",
        "made = outer()",
        "def counter():\n    n = 1\n    def read(): return n\n    return read",
        "closed = counter()",
        "if True:\n    def nested(): return 1\n    class Nested: pass",
        "exec('def from_exec(): return 1')",
        "Typed = type('Typed', (), {})",
        "class Real: pass",
        "Alias = Real",
        "def named(): pass",
        "other_name = named",
    ]);
    for name in ["f", "made", "closed", "nested", "from_exec", "other_name"] {
        assert_eq!(other(&repl, name), "function", "{name}");
    }
    for name in ["Nested", "Typed", "Alias"] {
        assert_eq!(other(&repl, name), "type", "{name}");
    }
}

#[test]
fn an_object_is_named_by_its_type() {
    let repl = session(&[
        "class Point: pass",
        "p = Point()",
        "import collections",
        "d = collections.deque()",
        "c = collections.Counter()",
        "dd = collections.defaultdict(int)",
        "r = range(3)",
        "e = ValueError('x')",
    ]);
    assert_eq!(other(&repl, "p"), "Point");
    assert_eq!(other(&repl, "d"), "collections.deque");
    assert_eq!(other(&repl, "c"), "Counter");
    assert_eq!(other(&repl, "dd"), "collections.defaultdict");
    assert_eq!(other(&repl, "r"), "range");
    assert_eq!(other(&repl, "e"), "ValueError");
}

#[test]
fn data_holding_anything_else_is_not_data() {
    let repl = session(&["x = [1, lambda: 1]", "y = {'a': range(2)}", "z = []\nz.append(z)"]);
    assert_eq!(other(&repl, "x"), "list");
    assert_eq!(other(&repl, "y"), "dict");
    assert_eq!(other(&repl, "z"), "list");
}

#[test]
fn data_over_the_room_asked_for_is_said_to_be_too_large() {
    let repl = session(&[
        "text = 'x' * 70000",
        "numbers = list(range(5000))",
        // a few objects that would be millions if written out, and a text held a thousand times
        "deep = [0] * 100\nfor i in range(3):\n    deep = [deep] * 100",
        "many = ['x' * 1000] * 1000",
        "small = [1]",
    ]);
    for name in ["text", "numbers", "deep", "many"] {
        assert_eq!(content(&repl, name), GlobalContent::TooLarge, "{name}");
    }
    assert_eq!(data(&repl, "small"), "[1]");
}

#[test]
fn the_room_is_for_all_the_globals_together() {
    let repl = session(&["a = 'x' * 600", "b = 'y' * 600", "c = 'z' * 100", "d = 4"]);
    let contents: Vec<bool> = repl
        .global_contents(1000)
        .into_iter()
        .map(|global| global.content == GlobalContent::TooLarge)
        .collect();
    // `b` does not fit after `a`, and takes nothing from those after it
    assert_eq!(contents, [false, true, false, false]);
}

#[test]
fn one_list_under_thousands_of_names_is_not_looked_through_for_each() {
    let repl = session(&[
        "big = list(range(3000))",
        "for i in range(2000):\n    exec(f'copy_{i} = big')",
        "late = list(range(100))",
        "tail = [1, 2]",
    ]);
    // 48,016 bytes of room go to `big`; the copies do not fit in the rest, and looking at them uses up what may be
    // wasted
    assert!(matches!(content(&repl, "big"), GlobalContent::Data(_)));
    assert_eq!(content(&repl, "copy_0"), GlobalContent::TooLarge);
    assert_eq!(content(&repl, "copy_1999"), GlobalContent::TooLarge);
    // so a larger value that would have fitted is no longer looked through, and a small one still is
    assert_eq!(content(&repl, "late"), GlobalContent::TooLarge);
    assert_eq!(data(&repl, "tail"), "[1, 2]");
    // without the copies, the later list fits
    let repl = session(&["big = list(range(3000))", "late = list(range(100))"]);
    assert!(matches!(content(&repl, "late"), GlobalContent::Data(_)));
}

#[test]
fn an_import_is_given_as_one() {
    let repl = session(&[
        "import math",
        "import collections as kinds",
        "from math import sqrt, floor as down, pi",
        "from collections import deque",
        "from random import *",
    ]);
    assert_eq!(source(&repl, "math"), "import math");
    assert_eq!(source(&repl, "kinds"), "import collections as kinds");
    assert_eq!(source(&repl, "sqrt"), "from math import sqrt");
    assert_eq!(source(&repl, "down"), "from math import floor as down");
    assert_eq!(data(&repl, "pi"), "3.141592653589793");
    assert_eq!(source(&repl, "deque"), "from collections import deque");
    assert_eq!(
        value_of(
            rebuilt(&repl),
            "(math.floor(sqrt(16)), down(pi), len(kinds.deque([1, 2])), len(deque([1])))"
        ),
        "(4, 3, 2, 1)"
    );
}

#[test]
fn what_an_import_of_everything_bound_is_given_by_its_name() {
    let repl = session(&[
        "from math import *",
        "other_name = sqrt",
        "from math import floor as ceil",
    ]);
    assert_eq!(source(&repl, "sqrt"), "from math import sqrt");
    assert_eq!(source(&repl, "ceil"), "from math import floor as ceil");
    assert_eq!(other(&repl, "other_name"), "function");
    assert_eq!(value_of(rebuilt(&repl), "(sqrt(4), ceil(2.5))"), "(2.0, 2)");
}

#[test]
fn a_name_that_an_import_bound_and_holds_something_else_now_is_not_that_import() {
    let repl = session(&["from math import sqrt", "import math", "sqrt = math.floor"]);
    assert_eq!(other(&repl, "sqrt"), "function");
    // bound again by the import that fits what it holds
    let repl = session(&["from math import sqrt", "from math import floor as sqrt"]);
    assert_eq!(source(&repl, "sqrt"), "from math import floor as sqrt");
    let repl = session(&["import math as m", "m = 3"]);
    assert_eq!(data(&repl, "m"), "3");
}

#[test]
fn what_a_session_holds_can_be_asked_of_one_loaded_from_a_dump() {
    let repl = session(&["def f(): return 1", "class C: pass", "x = [1]"]);
    let bytes = dump("test.py", None, &[], SessionRef::Idle(&repl)).unwrap();
    let Session::Idle(loaded) = Dump::load(&bytes).unwrap().state else {
        panic!("a repl dump loads a repl");
    };
    assert_eq!(source(&loaded, "f"), "def f(): return 1");
    assert_eq!(source(&loaded, "C"), "class C: pass");
    assert_eq!(data(&loaded, "x"), "[1]");
}

#[test]
fn asking_changes_nothing() {
    let repl = session(&["def f(): return 1", "from math import sqrt", "x = [1]"]);
    let before = repl.model_bytes();
    for _ in 0..3 {
        let _ = repl.global_contents(ROOM);
    }
    assert_eq!(repl.model_bytes(), before);
    assert_eq!(value_of(repl, "(f(), sqrt(4), x)"), "(1, 2.0, [1])");
}

#[test]
fn a_host_object_is_data_for_the_host_to_keep_or_to_leave_by_its_type() {
    // (it was `Other("Ship")` until the host asked to be able to keep references to what it hands in)
    let mut repl = plain();
    let class = MontyObject::class_type("Ship", monty_types::MontyUuid::from_bytes([1; 16]), true, false, []);
    let ship = MontyObject::class_instance(class, monty_types::MontyUuid::from_bytes([2; 16]), []);
    repl.feed_run("kept = given", vec![("given".to_owned(), ship)], PrintWriter::Disabled)
        .unwrap();
    let GlobalContent::Data(kept) = content(&repl, "kept") else {
        panic!("kept is {:?}", content(&repl, "kept"));
    };
    assert_eq!(kept.type_name(), "Ship");
}
