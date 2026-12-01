//! Two policies a host sets with `OsPolicy` for scripts it does not trust:
//! `denied_modules` (imports refused as if the module did not exist) and
//! `host_objects_read_only` (assignment to a host object raises).
//! Both are off by default, which is upstream's behaviour.

use monty::MontyRun;
use monty_types::{CompileOptions, MontyException, MontyObject, MontyUuid, OsPolicy};

fn host_object(name: &str, class: u128, instance: u128, attrs: Vec<(&str, MontyObject)>) -> MontyObject {
    MontyObject::class_instance(
        MontyObject::class_type(name, MontyUuid::from_u128(class), true, false, []),
        MontyUuid::from_u128(instance),
        attrs.into_iter().map(|(key, value)| (MontyObject::string(key), value)),
    )
}

/// Runs `code` with a host object named `player` (eager attribute `x` = 7) in scope.
fn run_with_player(code: &str, policy: OsPolicy) -> Result<MontyObject, MontyException> {
    let mut run = MontyRun::new(
        code.to_owned(),
        "test.py",
        vec!["player".to_owned()],
        CompileOptions::default(),
    )
    .unwrap()
    .with_os_policy(policy);
    run.run_no_limits(vec![host_object("Player", 1, 2, vec![("x", MontyObject::int(7))])])
}

fn run_plain(code: &str, policy: OsPolicy) -> Result<MontyObject, MontyException> {
    MontyRun::new(code.to_owned(), "test.py", vec![], CompileOptions::default())
        .unwrap()
        .with_os_policy(policy)
        .run_no_limits(vec![])
}

fn read_only() -> OsPolicy {
    OsPolicy {
        host_objects_read_only: true,
        ..OsPolicy::default()
    }
}

fn denying(names: &[&str]) -> OsPolicy {
    OsPolicy {
        denied_modules: names.iter().map(|name| (*name).to_owned()).collect(),
        ..OsPolicy::default()
    }
}

/// The error's last line, `Type: message`.
fn last_line(error: &MontyException) -> String {
    error.to_string().lines().last().unwrap_or_default().to_owned()
}

// === host objects ===

#[test]
fn by_default_assignment_changes_the_sandbox_copy() {
    let result = run_with_player("player.x = 100\nplayer.x", OsPolicy::default()).unwrap();
    assert_eq!(result, MontyObject::int(100));
}

#[test]
fn read_only_refuses_assignment_to_an_existing_attribute() {
    let error = run_with_player("player.x = 100", read_only()).unwrap_err();
    assert_eq!(
        last_line(&error),
        "AttributeError: cannot assign to attribute 'x' of 'Player': host objects are read-only"
    );
}

#[test]
fn read_only_refuses_assignment_of_a_made_up_attribute() {
    let error = run_with_player("player.health = 20", read_only()).unwrap_err();
    assert_eq!(
        last_line(&error),
        "AttributeError: cannot assign to attribute 'health' of 'Player': host objects are read-only"
    );
}

#[test]
fn read_only_refuses_setattr_and_the_value_stays() {
    let code = "
try:
    setattr(player, 'x', 100)
except AttributeError:
    pass
player.x
";
    assert_eq!(run_with_player(code, read_only()).unwrap(), MontyObject::int(7));
}

#[test]
fn read_only_leaves_reading_and_the_scripts_own_classes_alone() {
    let code = "
class Counter:
    def __init__(self):
        self.n = 0

c = Counter()
c.n = 5
c.n + player.x
";
    assert_eq!(run_with_player(code, read_only()).unwrap(), MontyObject::int(12));
}

#[test]
fn read_only_refuses_assignment_in_a_loop_without_leaking() {
    // The refused value is dropped each time; a leak would show in the memory counters of the fork's own tests.
    let code = "
refused = 0
for i in range(1000):
    try:
        player.x = [i, i]
    except AttributeError:
        refused += 1
refused
";
    assert_eq!(run_with_player(code, read_only()).unwrap(), MontyObject::int(1000));
}

// === modules ===

#[test]
fn by_default_every_module_imports() {
    for name in [
        "re", "os", "time", "datetime", "csv", "pathlib", "asyncio", "tomllib", "math",
    ] {
        let result = run_plain(&format!("import {name}\n1"), OsPolicy::default());
        assert_eq!(result.unwrap(), MontyObject::int(1), "import {name}");
    }
}

#[test]
fn a_denied_module_is_not_found() {
    let error = run_plain("import re", denying(&["re"])).unwrap_err();
    assert_eq!(last_line(&error), "ModuleNotFoundError: No module named 're'");
}

#[test]
fn a_denied_module_is_refused_in_every_import_form() {
    for code in ["import re", "import re as r", "from re import sub", "from re import *"] {
        let error = run_plain(code, denying(&["re"])).unwrap_err();
        assert_eq!(
            last_line(&error),
            "ModuleNotFoundError: No module named 're'",
            "form: {code}"
        );
    }
}

#[test]
fn denying_a_package_denies_its_submodule() {
    for code in ["import os.path", "from os import path", "import os"] {
        let error = run_plain(code, denying(&["os"])).unwrap_err();
        assert!(last_line(&error).starts_with("ModuleNotFoundError"), "form: {code}");
    }
}

#[test]
fn denying_one_module_leaves_the_others() {
    let result = run_plain(
        "import math\nimport json\nmath.floor(2.5) + len(json.dumps([1]))",
        denying(&["re"]),
    );
    assert_eq!(result.unwrap(), MontyObject::int(5));
}

#[test]
fn a_denial_is_caught_like_any_missing_module() {
    let code = "
try:
    import re
    found = True
except ImportError:
    found = False
found
";
    assert_eq!(run_plain(code, denying(&["re"])).unwrap(), MontyObject::bool(false));
}

#[test]
fn the_modules_a_host_keeps_still_work_while_others_are_denied() {
    // Every module the Voxunami scripting spec keeps must import and run something with the other nine denied,
    // in case one of them reaches a denied one itself.
    let denied = ["re", "os", "pathlib", "asyncio", "csv", "tomllib", "time", "datetime"];
    let cases = [
        ("math", "math.sqrt(16.0)"),
        ("random", "random.seed(1)\nrandom.random() < 1.0"),
        ("itertools", "list(itertools.chain([1], [2]))"),
        ("functools", "functools.reduce(lambda a, b: a + b, [1, 2, 3])"),
        ("collections", "collections.Counter('aab')['a']"),
        ("dataclasses", "dataclasses.is_dataclass(1)"),
        ("json", "json.loads(json.dumps({'a': [1, 2]}))['a'][1]"),
        ("statistics", "statistics.mean([1, 2, 3])"),
        ("copy", "copy.deepcopy([1, [2]])[1][0]"),
        ("bisect", "bisect.bisect([1, 3, 5], 4)"),
        ("fnmatch", "fnmatch.fnmatch('abc', 'a*')"),
        ("decimal", "decimal.Decimal('1.5') + decimal.Decimal('1')"),
        ("hashlib", "hashlib.sha256(b'a').hexdigest()[:4]"),
        ("base64", "base64.b64encode(b'a')"),
        ("binascii", "binascii.hexlify(b'a')"),
        ("unicodedata", "unicodedata.name('a')"),
        ("typing", "typing.Optional[int] is not None"),
        ("annotationlib", "annotationlib is not None"),
        ("sys", "sys.version_info[0]"),
    ];
    for (module, expression) in cases {
        let code = format!("import {module}\n{expression}");
        let result = run_plain(&code, denying(&denied));
        assert!(
            result.is_ok(),
            "{module}: {:?}",
            result.err().map(|error| last_line(&error))
        );
    }
}
