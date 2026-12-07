# Voxunami fork of Monty

This fork of [pydantic/monty](https://github.com/pydantic/monty) exists for one reason: **scripts must give the same bits on
every platform.** Voxunami's simulation must be bit-identical on Windows and Linux, and a script that prints `math.sin(x)` or
draws `random.gauss()` may feed the simulation.

Upstream's `math` module, `**` on floats, complex powers and `random` call Rust's `f64::sin`, `f64::exp`, `f64::powf` and
friends, which call the C library of the target (glibc, the Windows UCRT, Apple's libm). Those differ in the last place for a
few percent of inputs. Measured on 2026-11-14 with 5,000 random inputs of 21 functions, Windows against glibc: 6.2 percent of
results differed (`sin` 3.2, `cos` 3.5, `exp` 0.6, `pow` 0.2, `sinh`/`cosh`/`cbrt` about 27). A hand-picked probe of 11
inputs showed no difference at all, so the tests here use thousands of generated inputs.

## What this branch changes

Branch `deterministic-math`, based on tag `v1.6.0`.

- `crates/monty/src/portable_math.rs` (new): one function per platform-dependent operation, each forwarding to the pure Rust
  `libm` crate (`sin cos tan asin acos atan atan2 sinh cosh tanh asinh acosh atanh exp2 exp_m1 ln ln_1p log2 log10 powf
  cbrt hypot mul_add`), except `exp`, which is `metallic`'s (see "`exp` comes from `metallic`" below). `mul_add` is
  `libm::fma`, which is exact on every target.
- Every call site in `math`, `random`, complex numbers, `**` on floats and the f-string digit count now calls it.
- `clippy.toml` bans the 25 platform methods (`disallowed-methods`), so a new call site cannot reintroduce the platform. Two
  sites outside the sandbox (a duration printer in `monty-runtime`, telemetry JSON in `monty-pool`) are exact integer
  arithmetic and carry a reason.
- `crates/monty/tests/portable_math.rs` (new): every one-argument `math` function, `log` with and without a base,
  `pow`, `**`, `atan2`, `hypot`, `fma` compared bit for bit with the crate behind them over 6,000 generated inputs each,
  correctly rounded values of `exp` at points where a library was wrong, and a golden test of seeded `random`
  distributions and complex powers.

A third change, a deterministic memory limit, is described under "Third change" below.

### `exp` comes from `metallic` (2026-11-27)

`libm::exp(1.0)` is one unit in the last place above `math.e`, which CPython does not do and upstream's
`test_cases/math__module.py` asserts. Measured on 2026-11-26 against 200-bit reference values:

- `metallic` 0.3.2 (MIT, pure Rust): no misrounded result in 460,000 inputs, no wrong edge case in 3,638, identical bits
  on Windows and Linux, with and without the CPU's fused multiply-add.
- `pxfm` 0.1.30: **do not use it.** Its `exp` is up to five times off near -709 and its two CPU paths differ.
- `metallic` is slower (`exp` 57 ns a call against 5), and young (one author, much of it written with an AI), so it
  serves `exp` alone. Using it everywhere would bring the share of results differing from CPython on Linux from 8.57 to
  4.53 percent; `exp` alone brings it to 8.15.

It is pinned exactly (`=0.3.2`). Taking it changed the last bit of one pinned value, `random.gammavariate(2.5, 1.0)`
with seed 12345; any seeded distribution or complex power that calls `exp` can differ in its last digits from before.
Its results on wasm32 and on 32-bit targets have not been compared.

### `pow` stays `libm`'s, for performance (decided 2026-11-30)

`math.pow` and `**` on floats use `libm::pow`. It gives `10 ** -5` as `9.999999999999999e-06` (also -11, -17, -20, -21),
where CPython says `1e-05`; `metallic::pow` is right at every exponent from -1 to -22. **We keep `libm` only because of
speed.** Results are the same on every platform either way.

Extra time per loop pass with `metallic::pow` (2026-11-28; Windows release build, loop inside a function, median of 24
alternating rounds):

| loop body                     | `portable-float-math` | `deterministic-math` |
|-------------------------------|-----------------------|----------------------|
| `x ** y`, `x ** 1.5`          | 26 to 28%             | 29%                  |
| `10.0 ** -k`, `1.05 ** n`     | 31 to 36%             | 33 to 35%            |
| `x ** 2`, `x ** 0.5`          | 56 to 61%             | 58 to 59%            |
| `(x ** 2 + y ** 2) ** 0.5`    | 116%                  | 112%                 |

`libm` answers the exponents 2 and 0.5 with `x * x` and `sqrt`; `metallic` took as long for them as for any other.
An alternative not built or timed: `libm` for the exponents -1, 1, 2 and 0.5, where its shortcuts are already exactly
rounded, and `metallic` for the rest. It would fix `10 ** -5` and leave other exponents about as much slower as above.

## Second change: a deterministic step budget (phases 0 to 3 of the plan)

A time limit cuts a script off at a different instruction on a slow machine than on a fast one. A **step budget** counts
work instead, so the cut-off is the same everywhere. Plan and reasons: `docs/monty-step-budget-plan.md` in the Voxunami
repository.

- `ResourceLimits::max_feed_steps` and `max_turn_steps` (builders of the same names). Exceeding one raises an uncatchable
  `TimeoutError` ("turn step limit exceeded: N steps > M steps"), like the time limits. Time limits stay.
- A step is one bytecode instruction, plus 64 for every 64 items a native loop works through (`check_time_every`). The run
  loop charges its instructions at each checkpoint and again when it returns, so a short callback called from native code
  (a sort key, a `map` function, `__eq__` in a list search) is counted too; without that charge a quarter to a third of
  such work went uncounted (measured).
- `ResourceTracker::steps()`, `feed_steps()`, `turn_steps()` read the counts; they count even when no limit is set. The
  feed and session counts are saved in a dump; the turn count starts again, like the turn time. A dump written before this
  change still loads (the fields have defaults).
- The count depends on the bytecode compiler: a Monty release that compiles differently changes every script's count. The
  three pinned counts in `crates/monty/tests/step_budget.rs` (`GOLDEN_STEPS`) show it at once.
- **Over the wire (phase 5):** see "Step budgets over the worker protocol" below.
- Cost, measured on Windows with a release build: tight loops (`fib(27)`, a 5M-iteration loop) within 1 percent of
  unpatched; a callback-heavy sort (300,000 key calls) about 6 percent slower, the price of charging every nested call.

### Native operations that do a lot of work in one call (phase 4)

A loop polls the budget, but one call such as `'x' * 10**8`, `text.upper()`, `list.insert(0, x)`, `a * a` on a big
integer or `Decimal ** n` at high precision does its work between two polls, so a script could repeat it a million times
inside a budget. Measured on 2026-11-16 (about 100 operations and about 300 method calls, results in the Voxunami
repository under `docs/history/spikes/scripting/`): a plain instruction costs about 4 ns a step, and these operations
cost 1 to 3,000,000 ns per step before the charges. `crates/monty/src/native_work.rs` charges each one, before it does
its work, from sizes known in constant time, so the charge is the same on every machine:

- text and bytes: 1 step per 16 bytes. Methods, `+`, `*`, comparisons, slices, `hash`, `repr`, and the text arguments of
  `hashlib`, `base64`, `binascii`, `unicodedata`, `re`, `json`, `fnmatch`, `tomllib`, `csv`. A search (`find`, `index`,
  `rfind`, `rindex`) is charged after the call for the stretch it scanned; `in` on text charges the whole haystack;
- containers: 1 step per item copied or hashed (`copy`, `a + b`, `a * n`, `set(s)`, `{**d}`, set algebra); 1 step per 16
  items moved (`insert`, `pop(i)`, `reverse`, `clear`, `deque.rotate`);
- big integers, in 64-bit limbs on every platform: `limbs_a * limbs_b / 1024` for `*` and `**`; quotient limbs times
  divisor limbs over 256 for `//`, `%`, `divmod`; `limbs^2 / 8` for `gcd`; `/ 128` for `isqrt`; per exponent bit
  `modulus_limbs^2 / 128` for three-argument `pow` (which now also stops partway when a budget runs out); a shift costs
  1 step per 16 limbs; `comb` and `perm` charge `k * limbs / 32`;
- `Decimal`: `p^2 * isqrt(p) / 600` for `exp`, `ln`, `log10` and powers, `p^2 / 2000` for `sqrt` (p = the context
  precision), which is what 250 to 2000 digits measured and what 20,000 digits confirmed: a power at precision 20,000
  took 15.6 s for 94 million steps, 166 ns each.

Sizes below a rate divide down to zero, so ordinary scripts keep exactly the counts they had (the golden counts in
`tests/step_budget.rs` did not move). Tests: `tests/native_work.rs`, `native_work_numbers.rs`, `native_work_decimal.rs`;
each failed before its charge existed.

Known gaps: `re.sub` on a large string takes more than linear time (1 MB about 2 s, 4 MB 40 to 70 s) for a reason not
found, probably in `fancy-regex` or its `captures_iter`; the text charge makes a budget stop a loop of such calls, but one
huge call cannot be interrupted. List and tuple slices, `bytes` slices, `list.index`, `sorted` and similar already polled
per item and are not charged twice.

### Step budgets over the worker protocol (phase 5)

`monty-pool` drives worker processes over the protobuf protocol of `monty-proto`, so the budgets have to cross it.

- `ResourceLimits` in `monty.proto` gains `optional uint64 max_feed_steps = 9` and `max_turn_steps = 10`; unset means
  unlimited, and an unset field is not encoded, so a client that sets neither sends the bytes it always did. The
  checked-in generated code (`src/generated`, `tests/oracle`) is regenerated with `make generate-proto`, which needs a
  nightly rustfmt for the import style.
- The worker enforces the budgets alone. There is no client-side backstop and no echo on `WorkerEvent`: a step budget is
  deterministic, so there is nothing for the pool to supervise the way it supervises a time budget on a stalled worker.
  A restored session keeps the budget in its dump and the worker's own `Configure` can only tighten it.
- `PROTOCOL_VERSION` is 10 (upstream main uses 9 for an unrelated change). Only the worker checks versions, so this is
  what makes an old worker refuse a new client: an old worker would otherwise ignore the unknown fields and run the script
  with no step budget at all. `MIN_SUPPORTED_PROTOCOL_VERSION` stays 7. **If upstream later uses 10 for something else,
  renumber ours when merging**, and keep the rule that a client sending step limits must declare a version that a worker
  without them rejects.
- Options: `--max-feed-steps` and `--max-turn-steps` on the standalone `monty` CLI; `max_feed_steps` and `max_turn_steps` in
  the Python `ResourceLimits` dict; `maxFeedSteps` and `maxTurnSteps` in the JavaScript `ResourceLimits`.
- **Not supported:** the WebAssembly component interface (WIT) has no step fields, so a wasm session runs without them;
  the JavaScript wasm transport throws if either is set rather than dropping it.
- Tests: wire round trip and field independence (`monty-proto/tests/roundtrip.rs`); a configured worker stops a runaway
  feed, two workers stop at the same count, a restored session keeps and can only tighten its budget
  (`monty-proto/tests/dispatch.rs`); two real worker processes through `monty-pool` stop a script at the same step
  (`monty-pool/tests/pool_test.rs`). The Python and JavaScript tests were written but not run (they need the extension
  and node builds).

## Third change: a deterministic memory limit, `max_model_memory`

`max_memory` reads the bytes the whole process has requested from its global allocator, so the step at which it stops a
runaway script moves with anything else that allocates. Measured on Windows (a debug build, `max_memory` of 1 MB under
`monty-alloc`, the step at which `MemoryError` fired for a script appending small lists):

| Condition                                          | Step              |
|----------------------------------------------------|-------------------|
| Quiet process, four runs, two processes            | 55,296 every time |
| Another thread allocating and freeing 20-170 KB    | 32,776 to 41,216  |
| The host grew by 300 KB after the limit was armed  | 36,864            |

Without `monty-alloc` as the global allocator (an embedding in a game, which cannot give its allocator to Monty) the limit
only refuses single oversized requests and never sees a loop that keeps small objects.

So there is a second limit beside it, not a replacement: `ResourceLimits::max_model_memory` (`max_model_memory` in
Python, `maxModelMemory` in JavaScript, `--max-model-memory` on the CLI). It leaves `max_memory` alone, which stays the
allocator-backed hard backstop in a worker and costs upstream merges nothing. The two can be set together.

### What it counts

A fixed cost table over the logical size of every live heap object (`crates/monty/src/heap/model.rs`; the prices are
pinned by `tests/model_memory_costs.rs`):

| Object                         | Price in bytes                                                                |
|--------------------------------|-------------------------------------------------------------------------------|
| any heap object                | 96, plus its contents                                                         |
| `str`, `bytes`, `Path`         | its length in bytes                                                           |
| `list`, `tuple`, `deque`       | 16 per item (the length, not the spare capacity)                              |
| `dict`, and instance, class, module attributes | 72 per entry                                                  |
| `set`, `frozenset`             | 40 per element                                                                |
| integer too big for `i64`; `Decimal` | 8 per 64-bit word                                                       |
| boxed payload (instance, named tuple, partial, cache, match, class, module) | 112 more                         |
| closure                        | 8 per captured cell, 16 per default                                           |
| `lru_cache`                    | 56 per remembered call                                                        |
| compiled regular expression    | 2,048 plus 64 per character of the pattern                                    |
| `random.Random`                | 2,560                                                                         |
| buffering `itertools` adaptor  | 16 per value it holds (`cycle`, `tee`, `product`, `combinations`, `permutations`) |
| globals and stack              | 16 per slot; 128 per call frame                                               |
| source compiled by `eval`/`exec`, and each file served to an `import` | 640 per snippet plus 12 per byte of source, kept for the session; none if it does not compile |

Small ints, floats, bools, `None` and strings short enough to live inside a value cost nothing beyond their slot. An
object that two names point to is priced once. Garbage that nothing points to stops counting when it is freed; an
unreachable cycle counts until the collector runs, as it does for the allocator.

`HeapData::model_bytes` matches every payload type with no wildcard arm, so a new type cannot be added without being priced.
A unit test checks that the two prices that are meant to be real layouts (the entry and the value) still are.

### When it is measured

At the dispatch checkpoint, every 256 instructions, and at the end of every host turn, a counter-only test says whether a
walk of the heap is due. A walk is due when the last count, plus what the session has told the tracker it took on since
(every new heap object, every pre-checked bulk allocation), plus 12 bytes for each step taken (for pushes into a buffer
that already has room, which nothing reports), could be over the limit. Walks are spaced at least 256 steps and half as
many steps as there are live objects apart, so walking costs a bounded share of the run whatever the heap size, except
that a bulk allocation of an eighth of the limit is measured at once. A walk is charged to the step budget at one step per
four live objects. A single request larger than the whole limit is refused before it is made.

Every input to that decision is a count the program produced (steps, bytes by the table, live objects), so a walk falls at
the same point on every machine.

### What it guarantees and what it does not

- **The step at which a script stops is a function of the program and its inputs.** The same on every platform that
  builds this table, whatever else the process does, in any worker, after a dump and restore (the schedule is part of
  the saved tracker). Measured: five runaway scripts stop at pinned steps (`runaways_stop_at_pinned_steps`), identically
  in four threads at once beside a thread that allocates and frees all the while, in separate runs, and in two real worker
  processes behind `monty-pool`.
- **It is a convention, not a measurement.** Against the allocator (`LIVE_MEMORY` growth, Windows, 64-bit, debug build) the
  model ran from 0.75 to 0.97 of real use and never above it: 10,000 small lists 0.85, 10,000 strings 0.89, a 10,000-entry
  dict 0.86, 1,000 instances 0.97, 10,000 tuples 0.88, a 10,000-element set 0.94, 1,000 big integers 0.93, a 1 MB string
  0.96, a list of 100,000 ints 0.75. The shortfall is mostly spare capacity in lists grown by pushes (up to twice the
  length), which the model ignores on purpose because capacity depends on how a buffer grew and on the standard library.
  Real use can be up to about twice the model's count, plus the allocator's own overhead. Keep `max_memory` armed in a
  worker if the process itself must stay bounded.
- **The limit can be passed before the script is stopped.** A heap of a few hundred objects is measured every 256 steps
  and passed by a few kilobytes at most. A heap of 200,000 objects is measured every 100,000 steps, so a runaway that
  adds 18 bytes a step could pass the limit by about 5 percent (measured: 1.4 percent of 40 MB). By the constants,
  the worst case is an eighth of the limit for what the session was told about, plus about a sixteenth of the session's
  size for what it was not (read from the constants, not measured as a bound).
- **Spiking inside one instruction is not seen.** The count is taken between instructions, so a call that holds a large
  temporary while it runs is only seen if the temporary is still there afterwards.
- **Source compiled by `eval` and `exec`, and the files the host serves to an `import`, are counted**, because each keeps
  its source and code for the life of the session and shares nothing with the last (2,000 `exec('x = 1')` kept 1.29 MB,
  measured, while the model saw 16 bytes). A file whose body raises is forgotten and read again by the next `import`, so a
  `try: import m` loop keeps one more copy each time; the model sees it, and a test pins both the price and the stop.
  Measured against the allocator (release build, Windows, 500 repeats each; model over real): plain statements 0.80 to 1.15
  (a 6-byte source 0.80, 200 bytes 0.89 to 0.93, 2 KB 1.05 to 1.15), but two shapes of source are far off. Twenty function
  definitions (about 600 bytes) cost real memory at 1.8 times the model (model 0.56 to 0.59 of real), and 2 KB of comment
  costs almost nothing real (model 8.1 to 8.6 times real, which errs towards stopping early). Both hold for `eval`/`exec`
  and for files alike, since they share one path; the `exec` figure of 0.95 to 1.08 given earlier was for plain
  assignments only. The code the host feeds to the session directly is the host's to bound and is not counted.
- **Not counted:** the host's print buffers, the operand stack's spare capacity, the path string of an imported file, and the contents of `csv`, `os.scandir` and open-file objects, which are priced as fixed objects (96 bytes,
  or 208 when the payload is boxed).
- **Capacity must never reach the schedule.** The growth pre-checks that come from buffer capacities (`check_growth`,
  `check_pending_allocation`) are deliberately kept out of the model: a restored list has capacity equal to its length,
  a grown one does not, and an early version that counted them stopped a restored session 80 steps later than the
  original. Likewise a walk is scheduled by the number of live objects, not heap slots, which a restore compacts.

### Cost

Release build, Windows, median of seven runs, against a clean checkout of the commit before this change (nanoseconds per
step): a plain arithmetic loop 4.20 before and 4.23 after with no limit set, 4.24 with a model limit far away; an
allocating loop 13.04 and 12.50 and 12.54; the same over a live heap of 100,000 lists 12.95, 12.79 and 13.28. With a
100,000-object heap kept within 15 percent of the limit the run took 33 percent longer, the price of measuring a large
heap often because it is near the limit.

### Over the worker protocol

`ResourceLimits` gains `optional uint64 max_model_memory = 11`, converted both ways (saturating on 32-bit, never dropping
the limit) and enforced by the worker alone, with no echo. `PROTOCOL_VERSION` is 11 so that a worker built before the
field existed refuses a client that sends it instead of running the script unlimited; it must be renumbered at a merge if
upstream takes 11. The WebAssembly component interface has no field for it, so a wasm session runs without it and the
JavaScript wasm transport throws if it is set.

Tests: `tests/model_memory_costs.rs` (17, the price of each kind of object), `tests/model_memory_limit.rs` (17, stopping
points, independence from the process, overshoot, garbage, shrinking in place, restore equivalence, tightening), the wire
round trip, the worker dispatch (the same message in three workers; a restored session keeps and tightens it), two real
worker processes behind `monty-pool`, and the Python and JavaScript limits tests.

## Fourth change: `__bool__` (2026-11-26) and `__len__` (2026-11-27) on user classes

Upstream dispatches no truth hook, so every instance is true. This fork calls `__bool__` with CPython's rules: it must
return a real `bool`, `__bool__ = None` refuses the truth test, and the class (not the instance) is asked. The behaviour
and both error messages follow upstream's open pull request 1086 (not merged on 2026-11-26), so that taking it later
replaces our method and little else.

`__len__` is a narrow version of the same request's: `len()` and truth tests ask it (after `__bool__`), with CPython's
checks (`__index__` accepted, negative and oversized answers refused). The request also makes every other consumer of a
length ask the class, which here would have meant changing `py_len` for every type. So `random.choice` and
`random.shuffle` still refuse a user instance, and `list(x)` does not call `__len__` as a size hint
(`docs/limitations/classes.md`). `instance_len` in `types/instance.rs` is the one place; drop it when upstream's lands.

The work inside either counts against the step budget, neither can call the host (they run synchronously, like
`__eq__`), and one that asks itself raises `RecursionError`. Tests: `test_cases/class__bool.py` and `class__len.py` (run
on CPython and on Monty), `tests/bool_dunder.rs` and `tests/len_dunder.rs`.

Verification on Windows after the merge and this change: `monty`, `monty-types` and `monty-runtime` 1,624 tests,
`monty-proto` 171, `monty-pool` 221, none failing; clippy (past the known `monty-fs` lint) and rustfmt clean; the Python
and wasm binding crates compile, but the Python and JavaScript test suites were not run again. `monty-datatest` 1,629
passed and the 3 known failed, with and without `memory-model-checks`. Under that feature `monty`'s own tests have one
failure, `the_overshoot_is_small_when_the_heap_is_big`: the slow build meets the test's time limit before its memory
limit, as it did before this change.

On 2026-11-27, with `exp` from `metallic` and `__len__`: Windows `monty`, `monty-types` and `monty-runtime` 1,631 tests,
`monty-proto` 171, `monty-pool` 221, none failing; `monty-datatest` 1,632 passed with and without `memory-model-checks`,
only `complex__all.py` and `time__struct_time.py` failing (their CPython half); the same one failure under that feature
as above. Linux (WSL): the first three crates 1,660 passed and the 3 known compile-fail snapshots failed. The `exp`
tests also pass on both with `-C target-feature=+fma`. The Python, wasm and JavaScript binding crates compile; their own
test suites were not run.

## Fifth change: two policies for hosts that run untrusted scripts (2026-12-01)

Two fields of `OsPolicy` (the policy a host sets before every feed, which also travels in a dump), both off by default,
so upstream's behaviour is the default:

- `denied_modules: Vec<String>`: an `import` of a listed top-level name (or a submodule of it) raises
  `ModuleNotFoundError: No module named '...'`, as if the sandbox had never had it. It is checked in
  `VM::import_absolute`, before the native, vendored and host lookups. Voxunami lists `re` (a call cannot be interrupted),
  `os`, `pathlib`, `asyncio`, `csv`, `tomllib`, `time` and `datetime`.
- `host_objects_read_only: bool`: assigning to an attribute of a host object (`obj.x = 1`, `setattr`) raises
  `AttributeError: cannot assign to attribute 'x' of 'Player': host objects are read-only`. Upstream lets the assignment
  change the sandbox's own copy, so a script that sets `player.flying = True` reads `True` back although nothing happened
  in the host. A host whose objects are live views turns this on.

Both fields have `#[serde(default)]`, so dumps made before them still load (`dump_compat.rs` checks this). **The wire
format does not carry them** (`monty-proto` fills the defaults); they are for a Rust embedder. Tests:
`crates/monty/tests/sandbox_policy.rs`, including that the 19 modules Voxunami keeps still run with the others denied.

## Sixth change: a session may keep the last value in `_` (2026-12-02)

`MontyRepl::with_last_value_binding()` (off by default): a snippet that ends in an expression whose value is not `None`
binds the global `_` to that value, as CPython's interactive prompt does; any other snippet, and one that raises, leaves
`_` alone. The flag is session state and travels in a dump. A host needs it to ask the session itself for `repr(_)` or
`str(_)`: the host's view of a returned object does not run the object's `__repr__` or `__str__`, and an instance sent
back to the session as an input is refused once nothing there holds it ("sandbox instance of 'X' no longer exists",
measured). The value is stored in `convert_frame_exit` and `Program::run_to_completion`, before it is exported. Tests:
`crates/monty/tests/last_value.rs`.

## Seventh change: a host can ask what a session's globals hold (2026-12-02)

`MontyRepl::global_contents(data_room)` lists every bound global, in the order the session first named it, with one of:
plain data (`None`, bools, numbers, texts, bytes, and lists, tuples, dicts, sets and frozensets of these) as a
`MontyObject`; the statement that binds the name again (the `def` or `class` statement at the top level of a snippet that
made the function or class held, decorators included, or an `import`); too large; or something else, by its type name. It
runs none of the session's code and changes nothing.

A host needs it to save a session as source and values. Voxunami cannot save the dump: loading a dump trusts every byte
of it, and a saved world can come from anybody.

- **`data_room` is shared** by all the globals (16 bytes a value, and the bytes of its texts), and bounds the work as
  well as the answer: a few steps make a list that holds one list over and over, or one list under thousands of names.
  After four times the room has gone on values that were not given, only small ones are looked at.
- **A class records where its `class` statement was** (`Class::made_at`, `#[serde(default)]`, so older dumps load; a
  class from one of those is "something else"). A function already carried its position.
- **An import is found by running it**: for a value that is a module's own function or type, each distinct
  `from M import ...` of the session's snippets is run in an empty session and what it binds compared, since a value does
  not say which module holds it.
- A lambda, a closure, a function or class made under an `if` or by `exec`, an alias under another name, and a decorated
  function whose decorator gave back something else are all "something else": no one statement says them.
- Tests: `crates/monty/tests/session_contents.rs`.

With it, a fix in `monty-types`: the host's `repr` of a tuple of one wrote `(4)`; it writes `(4,)`
(`a_tuple_of_one_has_its_comma`).

## Eighth change: a host can answer where the interpreter cannot suspend (2026-12-03)

Inside a sort key, the function given to `map`, `filter`, `max` or `itertools`, and every special method a class defines
(`__eq__`, `__bool__`, `__repr__`, ...), the interpreter is part way through native code and cannot pause for its host.
Upstream makes a host call there `NotImplementedError`, reports a lazy attribute of a host object as **missing**
(`sorted(players, key=lambda p: p.name)` fails with "object has no attribute 'name'") and lets `hasattr()` there answer
`False`, which is a wrong answer and no error.

`MontyRepl::set_inline_host(Some(Arc<dyn InlineHost>))` (off by default, so upstream's behaviour is the default) names
who answers there, on the spot: `look_up` for an unbound name or a host object's attribute, `call` for a function or a
method. The answers are taken as the matching resume takes them (a name found stays bound; `hasattr()` and `getattr()`
treat "undefined" as they do elsewhere); `Err` from the host ends the snippet uncatchably. Everywhere else execution
suspends as before, so a host serves both and should answer them alike.

- All such places end in `CallResult::finish_synchronously`, so this is one change (`bytecode/vm/inline.rs`), not one a
  builtin.
- The handle lives on the session and goes into each snippet's `Program`; both fields are `#[serde(skip)]`, so a dump
  carries none and a loaded session has none until the host sets one. Dumps and the wire format do not change.
- **Not asked there:** operating system calls (imports among them) and futures.
- A host that answers there is called while native code of the interpreter is on the Rust stack, and must not run code
  in the session that asks. Its time counts as the script's against a time limit; the step budget does not see it.
- Tests: `crates/monty/tests/inline_host.rs`.

## Ninth change: keys of a `dict` or `set` are spread, and a long chain costs steps (2026-12-03)

An `int` hashes as itself and a float with a fraction as its bits, and the table under `dict` and `set` picks a bucket
by the low bits of the hash. Ordinary keys therefore shared one chain: `0.5, 1.5, 2.5, ...`, multiples of a large power
of two, two numbers packed as `x << 32 | y`. Filling a set with them took time in the square of its size (32,000 such
floats: 655 ms in release), and the step budget did not see it. So did objects whose `__hash__` answers one number
(20,000 of them: 33 s).

- `bucket_hash` (`types/hash_table.rs`) stirs a Python hash before it files or looks up an entry. It is a fixed function,
  the same on every platform. `hash()`, the order of iteration, dumps and the wire format are as before.
- A lookup charges a step for each entry it looks at beyond 16, and for each comparison by `py_eq` beyond its first
  (`Walk`). Where keys are spread no lookup looked at more than 10 entries (five shapes of key and random ones, up to
  900,000), so ordinary scripts keep the counts they had; the golden counts did not move. Past 16 the count of a walk
  depends on how `hashbrown` lays out its table: the same on Windows and Linux on x86-64, perhaps not on a processor
  where it groups buckets differently.
- Measured in release on Windows: 100,000 floats `i + 0.5` into a set, 10 ms; the 20,000 objects of one hash are refused
  by a budget of 1,000,000 steps after 47 ms.
- The price: a large `dict` of integers counting up no longer lies in order in memory (200,000 built and read back:
  35.5 ms before, 44 ms after). Looking up integers that are not there got faster (100,000 in a set of 100,000: 135 ms
  before, 18 ms after); string keys, attributes and loops moved by a few percent at most.
- Not bounded exactly: keys picked on purpose can still cost more than their steps, up to about 0.2 s measured for a
  budget of 1,000,000.
- Tests: `crates/monty/tests/hash_chains.rs` and `patterned_hashes_do_not_share_a_chain` in `types/hash_table.rs`. At a
  merge, a new caller of `PyHashTable::find`, `try_find` or `pop_last` gets a `Walk` that it must charge.

## Tenth change: an object the host made can be kept (2026-12-06)

`MontyRepl::global_contents` gave `Other("Player")` for a global that holds an object the host handed in (a
`ClassInstance`), and for a list or dictionary that held one. A host that wants to keep a reference to a thing in its game
(a player, a ship) across a restart could not. Now such a global is `Data`, the object given as it was handed in: its
class (name, id, whether it is a dataclass) and the attributes it carries, which are plain data themselves. Put back by
`feed_with` inputs it is the same object: equal to one made the same way, unequal to any other. The host decides whether
to keep it: one that does not wants nothing changed, for it only has to leave a `ClassInstance` out as it leaves out any
other value it does not know.

- Not given: an object of a class the script made (still `Other`), and an object whose attributes are not plain data.
- The wire formats and the dump are as before.
- Tests: five new in `tests/session_contents.rs`; the one that said a host object is `Other` now says it is data.

## Eleventh change: a host can turn runtime compilation off (2026-12-07)

`MontyRepl::set_runtime_compilation(false)` (on by default, so upstream's behaviour is the default) makes `eval()`,
`exec()`, evaluated annotation strings and imports of files raise `RuntimeError` in the snippets fed from then on. For a
host that runs a snippet with more power than whoever gives it its arguments has (a function its owner shares with their
own rights): rebinding the names `eval` and `exec` in the script would not do, since a `del` brings the builtins back.
The check is in `compile_snippet`, which every way of compiling while code runs goes through; at a merge, a new way that
does not would escape it. It is the host's setting, not part of a dump.

- Tests: `crates/monty/tests/runtime_compilation.rs`.

## Verification status (2026-11-16)

- Windows, after the memory limit: `monty`, `monty-types` and `monty-runtime` 1,497 tests, `monty-proto` (with the
  `worker` feature) 156, `monty-pool` 195, none failing, including the golden step counts. Clippy (denying warnings) and
  nightly rustfmt are clean for those crates.
- Linux (WSL), the same: `monty`, `monty-types`, `monty-runtime` 1,526 passed and 3 failed, `monty-proto` 156, `monty-pool`
  248. The three failures are the compile-fail snapshot tests `readonly_mutable_projection`, `smuggle_and_swap_reader` and
  `smuggle_heap_read` in `heap_reader_compile_fail` (Linux only, and not run under `memory-model-checks`, which is how the
  earlier Linux runs were configured): they fail identically on an untouched copy of upstream `main` with Rust 1.99, which
  prints one more "this error originates in the macro" note than the stored snapshots have. This change does not move the
  line numbers those snapshots print (`mod model` is declared at the bottom of `heap/mod.rs` for that reason).
- The pinned stopping steps of the memory limit (`runaways_stop_at_pinned_steps`) were read on Windows and hold on Linux.
- Python and JavaScript, run for the first time on 2026-11-16 (`uv sync`, `maturin develop`, `npm install`). On Linux the
  whole Python suite passes (1,743 passed, 15 skipped) and the whole JavaScript vitest suite passes (772 passed, 3
  skipped), the step and memory limit tests among them. On Windows `test_limits.py` has 37 passing and the JavaScript suite
  passes; the whole Python suite there has 56 failed and 82 errors, all in filesystem, path, mount, zoneinfo and
  README-example tests, none in limits, and none on Linux, so they are the Windows environment.
- Running the Python suite for the first time found a miss of phase 5: `test_remote.py` kept a snapshot of the accepted
  limit keys that lacked the step keys. It lists the memory key too now.
- Mutation experiments on the memory limit's tests: 12 rules broken one at a time, each noticed by at least one test; one
  rule (measure a bulk allocation at once) is noticed only by a unit test, because step charges make it redundant in
  practice. Results are in the Voxunami repository, `docs/history/spikes/scripting/monty_mutation_results_2026-11-16.txt`.
- Known failures that are not ours, each reproduced on a pristine copy: `monty-proto`'s `dispatch` test binary aborts with
  "`Value::Ref` dropped without calling `drop_with()`" in `async_calls_suspend_without_accepting_streamed_calls` when
  `monty` is built with `memory-model-checks` (upstream `main`, Windows and Linux; run that binary without the feature).
  `monty-fs` fails clippy `unnecessary_wraps` on Windows and `monty-pool`'s tests have Windows-only unused imports.
- A test that builds its own big numbers must stay small: test builds are unoptimized, and an early modular-power case ran
  past a 20 second safety net on Linux.

## Tracking upstream

The branch was cut from the `v1.6.0` tag. Upstream `main` had moved 36 commits by 2026-11-16 with no newer release tag.
`deterministic-math` now follows upstream `main` (owner's decision 2026-11-16): it merged it (three small conflicts) and the
golden step counts did not move, so the compiler is unchanged. One thing the merge changed: upstream's new shared table copy (`hash_table.rs`, `copy_table`) polls the
tracker once per entry, so the method-level charges for dict and set copies and set algebra were dropped there to avoid
counting them twice; on the `v1.6.0` line they are still needed. Count drift is the risk of following upstream: watch
`GOLDEN_STEPS` in `tests/step_budget.rs` at every merge.

Merged again on 2026-11-26 (upstream `main` at `a96e6bd7`, 55 commits, past v1.7.0; four small conflicts). Upstream
still used wire protocol 9, so ours stays 11. What the merge needed and showed:

- Three new heap payloads, `asyncio.Task`, `asyncio.wait`'s awaitable and the `map`/`filter` iterator, were refused by the
  memory model's exhaustive match until priced. A task costs its name (the script chooses it) and one reference an awaiter;
  a pending wait one reference per entry it holds.
- The 286-operation method sweep and the builtin audit gave the same step counts and outcomes before and after, but for one
  case: sorting strings short enough to live inside the value now takes about 1 step an item instead of about 17. Upstream's
  `Value::as_str` made them reach the fast sort that numbers always took, whose comparisons were never charged. Nothing we
  charge was removed; the sort is also faster (70 ms to 44 ms for 300,000).
- One upstream test case, `test_cases/math__module.py` (`math.exp(1) == math.e`), had failed since the first change,
  unseen because `monty-datatest` had not been run here (2026-11-26 was its first run; it needs a Python 3.14 library on
  `PATH`). Fixed on 2026-11-27 by taking `exp` from `metallic`, and on the upstream-facing branch `portable-float-math`
  on 2026-11-28 (623f25e8, with upstream `main` merged in). Run `monty-datatest` after every merge: `cargo test` does not.
- The same run fails `complex__all.py` and `time__struct_time.py` in their CPython half (CPython 3.14.10 on Windows), which
  runs no code of this fork.

## What is deliberately not changed

- `sqrt`, `floor`, `ceil`, `trunc`, `abs`, `copysign`, `%` are exact by definition.
- `f64::powi` is repeated multiplication supplied by `compiler-builtins`, not the C library.
- `math.gamma`, `lgamma`, `erf`, `erfc` already used `libm` upstream.
- `Decimal` has its own arithmetic.

## Things to know

- The results are those of the `libm` version in `Cargo.lock` and of `metallic` 0.3.2. `libm` is not always the
  closest-rounded answer: it differs from the platform libraries in the last place on many inputs (for example `atanh` on
  about 39 percent of random inputs against the Windows UCRT). That is the price of one answer everywhere. A `libm`
  upgrade can change last digits, so the embedding project should pin it (`metallic` is pinned here).
- `10 ** -5` is `9.999999999999999e-06` here and `1e-05` in CPython. Kept for performance: see "`pow` stays `libm`'s".
- Where CPython prints a different last digit than this fork for `math.sin(x)`, this fork is the one that is the same
  everywhere.
- To update: fetch upstream, check out the new release tag as a new branch, re-apply with `git cherry-pick` of the commits of
  this branch, and run `cargo test -p monty --features memory-model-checks`.

The same fix could be offered upstream as an optional feature; it is not a Voxunami-specific change.
