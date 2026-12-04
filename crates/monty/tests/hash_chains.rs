//! Keys that share one chain of a `dict` or `set`. A lookup there looks at every one of them, and the steps say so: a
//! few for nothing, then one each.
//!
//! The chains here are made on purpose, two ways: objects whose `__hash__` answers one number, and keys picked so that
//! the table files them in one bucket.

mod step_support;

use std::{
    collections::hash_map::DefaultHasher,
    fmt::Write as _,
    hash::{Hash, Hasher},
};

use step_support::{assert_step_error, charged, limits, run_probed};

/// How many entries a lookup looks at for nothing.
const FREE: u64 = 16;

const MIX_FIRST: u64 = 0xff51_afd7_ed55_8ccd;
const MIX_SECOND: u64 = 0xc4ce_b9fe_1a85_ec53;

/// The table's `bucket_hash`. If the two drift apart the keys made here no longer share a chain, and the tests fail.
fn bucket_hash(mut hash: u64) -> u64 {
    hash ^= hash >> 33;
    hash = hash.wrapping_mul(MIX_FIRST);
    hash ^= hash >> 33;
    hash = hash.wrapping_mul(MIX_SECOND);
    hash ^ (hash >> 33)
}

/// The number that multiplies with the odd `factor` to one.
fn inverse(factor: u64) -> u64 {
    (0..5).fold(factor, |guess, _| {
        guess.wrapping_mul(2_u64.wrapping_sub(factor.wrapping_mul(guess)))
    })
}

/// The `int` the table files under `bucket`.
fn integer_filed_under(bucket: u64) -> i64 {
    let mut hash = bucket;
    hash ^= hash >> 33;
    hash = hash.wrapping_mul(inverse(MIX_SECOND));
    hash ^= hash >> 33;
    hash = hash.wrapping_mul(inverse(MIX_FIRST));
    hash ^= hash >> 33;
    assert_eq!(bucket_hash(hash), bucket);
    // (an `int` hashes as its own bits)
    hash.cast_signed()
}

/// `count` integers in one chain, and one more that belongs there too, as lines of a script.
fn chain_of_integers(count: u64) -> String {
    let member = |index: u64| integer_filed_under(index << 20).to_string();
    let keys: Vec<String> = (0..count).map(member).collect();
    format!("keys = [{}]\nabsent = {}", keys.join(", "), member(count))
}

/// `count` objects with one hash between them, and one more.
fn chain_of_objects(count: u64) -> String {
    format!(
        "class Same:\n    def __hash__(self):\n        return 7\nkeys = [Same() for _ in range({count})]\nabsent = Same()"
    )
}

/// The steps `operation` takes on a chain of `count` beyond those it takes on a chain of [`FREE`], which is looked
/// along for nothing.
fn charged_beyond_free(chain: fn(u64) -> String, build: &str, operation: &str, count: u64) -> u64 {
    let run = |count| charged(&format!("{}\n{build}", chain(count)), operation);
    run(count) - run(FREE)
}

#[test]
fn a_lookup_that_misses_pays_for_each_entry_it_looks_at_beyond_the_free_ones() {
    for (build, operation) in [
        ("table = set(keys)", "absent in table"),
        ("table = frozenset(keys)", "absent in table"),
        ("table = dict.fromkeys(keys, 0)", "absent in table"),
        ("table = dict.fromkeys(keys, 0)", "table.get(absent)"),
        ("table = set(keys)", "table.add(absent)"),
        ("table = set(keys)", "table.discard(absent)"),
        ("table = dict.fromkeys(keys, 0)", "table[absent] = 1"),
    ] {
        for count in [FREE + 1, 1000] {
            assert_eq!(
                charged_beyond_free(chain_of_integers, build, operation, count),
                count - FREE,
                "{operation} on {count}"
            );
        }
    }
}

#[test]
fn taking_the_last_entry_pays_for_the_walk_to_it() {
    for (build, operation) in [
        ("table = set(keys)", "table.pop()"),
        ("table = dict.fromkeys(keys, 0)", "table.popitem()"),
    ] {
        assert_eq!(
            charged_beyond_free(chain_of_integers, build, operation, 1000),
            1000 - FREE,
            "{operation}"
        );
    }
}

#[test]
fn building_a_set_pays_for_every_walk_along_the_way() {
    let count = 1000;
    let chained = charged(&chain_of_integers(count), "table = set(keys)");
    let spread = charged(&format!("keys = list(range({count}))"), "table = set(keys)");
    // the entry added to a chain of `length` looks at all of it
    let expected: u64 = (0..count).map(|length| length.saturating_sub(FREE)).sum();
    assert_eq!(chained - spread, expected);
}

#[test]
fn objects_with_one_hash_pay_as_well() {
    // their lookup walks the chain twice (it looks again for what a comparison might have added), and compares each
    assert_eq!(
        charged_beyond_free(chain_of_objects, "table = set(keys)", "absent in table", 1000),
        3 * (1000 - FREE)
    );
}

#[test]
fn comparing_entries_with_one_hash_is_paid_for_however_few_they_are() {
    // each comparison beyond a lookup's first
    for count in [2, 5, FREE] {
        let steps = |count| {
            charged(
                &format!(
                    "{}
table = set(keys)",
                    chain_of_objects(count)
                ),
                "absent in table",
            )
        };
        assert_eq!(steps(count) - steps(1), count - 1, "{count}");
    }
    // and while a set is built: the entry added to `length` others is compared with each
    let build = |hash: &str| {
        charged(
            &format!(
                "class Held:
    def __init__(self, held):
        self.held = held
    def __hash__(self):
        return self.held
keys = [Held({hash}) for index in range({FREE})]"
            ),
            "table = set(keys)",
        )
    };
    let expected: u64 = (0..FREE).map(|length| length.saturating_sub(1)).sum();
    assert_eq!(build("7") - build("index"), expected);
}

#[test]
fn a_budget_stops_a_script_that_piles_up_one_chain() {
    let code = format!("{}\ntable = set(keys)", chain_of_objects(3000));
    let error = run_probed(&code, limits().max_feed_steps(1_000_000)).unwrap_err();
    assert_step_error(&error, "feed");
}

/// `count` strings of one length that the table files in one chain of a table of up to 64 buckets.
fn chain_of_strings(count: usize) -> Vec<String> {
    (0_u64..)
        .map(|index| format!("k{index:010}"))
        .filter(|text| {
            let mut hasher = DefaultHasher::new();
            text.as_str().hash(&mut hasher);
            let bucket = bucket_hash(hasher.finish());
            bucket.trailing_zeros() >= 6 && bucket >> 57 == 0
        })
        .take(count)
        .collect()
}

fn json_object(keys: &[String]) -> String {
    let mut text = String::from("{");
    for (position, key) in keys.iter().enumerate() {
        let comma = if position == 0 { "" } else { ", " };
        write!(text, "{comma}\"{key}\": 0").unwrap();
    }
    text + "}"
}

#[test]
fn reading_an_object_from_json_pays_for_its_chains() {
    let count = 40;
    let spread: Vec<String> = (0..count).map(|index| format!("p{index:010}")).collect();
    let read = |keys: &[String]| {
        charged(
            &format!("import json\ntext = '{}'", json_object(keys)),
            "table = json.loads(text)",
        )
    };
    let expected: u64 = (0..count as u64).map(|length| length.saturating_sub(FREE)).sum();
    assert_eq!(read(&chain_of_strings(count)) - read(&spread), expected);
}

#[test]
fn looking_up_an_attribute_by_name_counts_the_walk() {
    let names = chain_of_strings(41);
    let (absent, present) = names.split_last().unwrap();
    let on = |present: &[String]| {
        let present: Vec<String> = present.iter().map(|name| format!("'{name}'")).collect();
        charged(
            &format!(
                "class Box:\n    pass\nbox = Box()\nfor name in [{}]:\n    setattr(box, name, 0)",
                present.join(", ")
            ),
            &format!("found = hasattr(box, '{absent}')"),
        )
    };
    let chained = on(present);
    let short = on(&present[..16]);
    assert!(chained >= short + (40 - FREE), "{chained} against {short}");
}
