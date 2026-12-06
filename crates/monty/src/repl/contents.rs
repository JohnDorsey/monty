//! What a session's globals hold, as a host that keeps a session as source text and plain values sees it
//! ([`MontyRepl::global_contents`]).

use std::cmp::Reverse;

use ahash::{AHashMap, AHashSet};
use monty_types::{CompileOptions, MontyObject, PrintWriter, ResourceTracker};
use ruff_python_ast::{ModModule, Stmt};
use ruff_python_parser::{Parsed, parse_module};
use ruff_text_size::Ranged;

use super::MontyRepl;
use crate::{
    heap::HeapData,
    intern::FunctionId,
    parse::CodeRange,
    types::{Type, host_class::host_class_type, sequence::SequenceItems},
    value::Value,
};

/// One bound global of a session.
#[derive(Debug, PartialEq)]
pub struct SessionGlobal {
    pub name: String,
    pub content: GlobalContent,
}

/// What a global holds, for a host that wants to build it again in another session.
#[derive(Debug, PartialEq)]
pub enum GlobalContent {
    /// Plain data: `None`, a bool, int, float, str or bytes, or a list, tuple, dict, set or frozenset of plain data, and
    /// objects the host made (a `ClassInstance` it handed in, with the class and the attributes it carries), which are
    /// given as they were made. A value held in two places is given twice, so the two are no longer one when the data is
    /// put back.
    Data(MontyObject),
    /// Text that binds the name again when it is fed to a session: the `def` or `class` statement at the top level of a
    /// snippet that made the function or class held, decorators included, or an `import`. Running it gives what is held
    /// only as far as the names it uses are bound as they were.
    Source(String),
    /// Plain data, as far as it was looked at, that does not fit in what is left of the room.
    TooLarge,
    /// Anything else, by the name of its type: an object, a function no statement at the top level of a snippet made (a
    /// lambda, a closure, one from `exec`), data holding such a thing, or data that holds itself.
    Other(String),
}

/// How deep plain data may nest. Data that holds itself ends here too.
const MAXIMUM_DATA_DEPTH: usize = 32;

/// What each value in plain data takes of the room, besides the bytes of its text.
const VALUE_ROOM: usize = 16;

/// How many times the room may be spent on looking at values that turn out not to be given, before only small ones are
/// looked at. A session can hold one large list under thousands of names.
const WASTED_ROOMS: usize = 4;

/// The room a value is still looked at with after that.
const SMALL_ROOM: usize = 16 * VALUE_ROOM;

enum NotData {
    Other,
    TooLarge,
}

impl MontyRepl {
    /// Every bound global of the session, in the order the session first named them, with what it holds. `data_room` is
    /// the most room the plain data of all of them together may take: 16 bytes a value, and the bytes of its texts. A
    /// global takes of it in its turn, and one whose data does not fit takes nothing. It bounds the work as well, which
    /// matters because a few steps make a list that holds one list over and over: after four times the room has gone on
    /// values that were not given, only values of up to 256 bytes of room are looked at, and a larger one is said to
    /// be too large.
    ///
    /// It runs none of the session's code and changes nothing.
    #[must_use]
    pub fn global_contents(&self, data_room: usize) -> Vec<SessionGlobal> {
        let mut reading = Reading {
            repl: self,
            parsed: AHashMap::new(),
            imports: None,
            room: data_room,
            waste: data_room.saturating_mul(WASTED_ROOMS),
        };
        self.global_names
            .iter()
            .filter_map(|(slot, name_id)| {
                let value = self.globals.get(slot.index())?;
                if matches!(value, Value::Undefined) {
                    return None;
                }
                let name = self.interns.get_str(name_id);
                Some(SessionGlobal {
                    name: name.to_owned(),
                    content: reading.content(name, value),
                })
            })
            .collect()
    }
}

struct Reading<'repl> {
    repl: &'repl MontyRepl,
    /// The syntax trees of the snippets looked into, by the name of the snippet.
    parsed: AHashMap<String, Option<Parsed<ModModule>>>,
    /// What the session's `from module import …` statements give, once something is looked for among them.
    imports: Option<Imports>,
    /// What is left of the room for plain data.
    room: usize,
    /// What may still go on values that are not given.
    waste: usize,
}

/// For a name, the statements that bind it by importing, latest first, each with the fingerprint of what it gives.
type Imports = AHashMap<String, Vec<(String, String)>>;

impl Reading<'_> {
    fn content(&mut self, name: &str, value: &Value) -> GlobalContent {
        let offered = if self.waste == 0 {
            self.room.min(SMALL_ROOM)
        } else {
            self.room
        };
        let mut left = offered;
        let data = self.data(value, 0, &mut left);
        let looked_at = offered - left;
        match data {
            Ok(data) => {
                self.room -= looked_at;
                return GlobalContent::Data(data);
            }
            Err(_) => self.waste = self.waste.saturating_sub(looked_at),
        }
        match data {
            Err(NotData::TooLarge) => GlobalContent::TooLarge,
            _ => match self.source(name, value) {
                Some(source) => GlobalContent::Source(source),
                None => GlobalContent::Other(self.type_name(value)),
            },
        }
    }

    fn type_name(&self, value: &Value) -> String {
        // (a `defaultdict` and a `Counter` are held as dicts)
        if let Value::Ref(id) = value
            && let HeapData::Dict(dict) = self.repl.heap.get(*id)
        {
            return dict.kind_type().to_string();
        }
        value
            .py_type_name_heap(&self.repl.heap, &self.repl.interns)
            .into_owned()
    }

    fn data(&self, value: &Value, depth: usize, room: &mut usize) -> Result<MontyObject, NotData> {
        if depth > MAXIMUM_DATA_DEPTH {
            return Err(NotData::Other);
        }
        take(room, VALUE_ROOM)?;
        let interns = &self.repl.interns;
        Ok(match value {
            Value::None => MontyObject::none(),
            Value::Bool(value) => MontyObject::bool(*value),
            Value::Int(value) => MontyObject::int(*value),
            Value::Float(value) => MontyObject::float(*value),
            Value::InternString(_) | Value::InlineString(_) => {
                text(value.as_str_heap(&self.repl.heap, interns).ok_or(NotData::Other)?, room)?
            }
            Value::InternBytes(id) => bytes(interns.get_bytes(*id), room)?,
            Value::InternLongInt(id) => {
                let number = interns.get_long_int(*id);
                take(room, usize::try_from(number.bits() / 8).unwrap_or(usize::MAX))?;
                MontyObject::bigint(number.clone())
            }
            Value::Ref(id) => match self.repl.heap.get(*id) {
                HeapData::Str(string) => text(string.as_str(), room)?,
                HeapData::Bytes(_) => bytes(
                    value.as_bytes_heap(&self.repl.heap, interns).ok_or(NotData::Other)?,
                    room,
                )?,
                HeapData::LongInt(number) => {
                    take(room, usize::try_from(number.0.bits() / 8).unwrap_or(usize::MAX))?;
                    MontyObject::bigint(number.0.clone())
                }
                HeapData::List(list) => MontyObject::list(self.sequence(list.items(), depth, room)?),
                HeapData::Tuple(tuple) => {
                    MontyObject::tuple(self.sequence(SequenceItems::from_slice(tuple.as_slice()), depth, room)?)
                }
                HeapData::Set(set) => MontyObject::set(self.all(set.iter(), depth, room)?),
                HeapData::FrozenSet(set) => MontyObject::frozenset(self.all(set.storage().iter(), depth, room)?),
                // (a `defaultdict` and a `Counter` are held as dicts, and are not plain ones)
                HeapData::Dict(dict) if dict.kind_type() == Type::Dict => {
                    let mut pairs = Vec::new();
                    for (key, value) in dict {
                        pairs.push((self.data(key, depth + 1, room)?, self.data(value, depth + 1, room)?));
                    }
                    MontyObject::dict(pairs)
                }
                // an object the host made: given as it was handed in, which is what puts it back as it was
                HeapData::HostClass(object) => {
                    let class = host_class_type(&self.repl.heap, object.class_id());
                    let class = MontyObject::class_type(
                        class.name(interns),
                        class.type_id(),
                        true,
                        class.is_dataclass(),
                        [],
                    );
                    let mut attributes = Vec::new();
                    for (name, held) in object.attrs() {
                        attributes.push((self.data(name, depth + 1, room)?, self.data(held, depth + 1, room)?));
                    }
                    MontyObject::class_instance(class, object.instance_id(), attributes)
                }
                _ => return Err(NotData::Other),
            },
            _ => return Err(NotData::Other),
        })
    }

    fn sequence(&self, items: SequenceItems<'_>, depth: usize, room: &mut usize) -> Result<Vec<MontyObject>, NotData> {
        let mut converted = Vec::new();
        for index in 0..items.len() {
            converted.push(items.map_item(index, |item| self.data(item, depth + 1, room))?);
        }
        Ok(converted)
    }

    fn all<'a>(
        &self,
        values: impl Iterator<Item = &'a Value>,
        depth: usize,
        room: &mut usize,
    ) -> Result<Vec<MontyObject>, NotData> {
        let mut converted = Vec::new();
        for value in values {
            converted.push(self.data(value, depth + 1, room)?);
        }
        Ok(converted)
    }

    /// Text that binds `name` to what `value` is again, if there is such a text.
    fn source(&mut self, name: &str, value: &Value) -> Option<String> {
        if let Value::Ref(id) = value {
            match self.repl.heap.get(*id) {
                HeapData::Class(class) => {
                    return (class.name().to_cow(&self.repl.interns) == name)
                        .then(|| class.made_at())
                        .flatten()
                        .and_then(|position| self.class_statement(name, position));
                }
                HeapData::Module(module) => {
                    let imported = module.importable_name(&self.repl.interns)?;
                    return Some(if imported == name {
                        format!("import {name}")
                    } else {
                        format!("import {imported} as {name}")
                    });
                }
                _ => {}
            }
        }
        if let Some(function) = self.function_of(value)
            && let Some(source) = self.function_statement(name, function)
        {
            return Some(source);
        }
        self.import_from(name, value)
    }

    /// The compiled function behind a value that is a function over the module's own globals.
    fn function_of(&self, value: &Value) -> Option<FunctionId> {
        match value {
            Value::DefFunction(id) => Some(*id),
            Value::Ref(id) => match self.repl.heap.get(*id) {
                HeapData::FunctionDefaults(function) if function.globals.is_none() => Some(function.func_id),
                _ => None,
            },
            _ => None,
        }
    }

    /// The `def` statement at the top level of a snippet that made `function`, if it is `name`'s.
    fn function_statement(&mut self, name: &str, function: FunctionId) -> Option<String> {
        let position = self.repl.interns.get_function(function).name.position;
        self.statement(position, |statement, offset| match statement {
            Stmt::FunctionDef(definition) => {
                definition.name.as_str() == name && u32::from(definition.name.range.start()) == offset
            }
            _ => false,
        })
    }

    /// The `class` statement at the top level of a snippet that `position`, where a class was made, is the head of.
    fn class_statement(&mut self, name: &str, position: CodeRange) -> Option<String> {
        self.statement(position, |statement, offset| match statement {
            Stmt::ClassDef(definition) => {
                definition.name.as_str() == name
                    && u32::from(definition.range.start()) <= offset
                    && offset < u32::from(definition.name.range.start())
            }
            _ => false,
        })
    }

    /// The text of the statement at the top level of the snippet `position` is in that `is_it` says, given where
    /// `position` starts.
    fn statement(&mut self, position: CodeRange, is_it: impl Fn(&Stmt, u32) -> bool) -> Option<String> {
        let snippet = self.repl.interns.get_filename(position.filename);
        let source = self.repl.sources.get(snippet)?;
        let parsed = self.parsed(snippet)?;
        let statement = parsed
            .syntax()
            .body
            .iter()
            .find(|statement| is_it(statement, position.start_byte))?;
        source.get(statement.range().to_std_range()).map(str::to_owned)
    }

    fn parsed(&mut self, snippet: &str) -> Option<&Parsed<ModModule>> {
        if !self.parsed.contains_key(snippet) {
            let parsed = self
                .repl
                .sources
                .get(snippet)
                .and_then(|source| parse_module(source).ok());
            self.parsed.insert(snippet.to_owned(), parsed);
        }
        self.parsed.get(snippet)?.as_ref()
    }

    /// The `from module import …` of the session that gives `value` under `name`, the latest if several do.
    fn import_from(&mut self, name: &str, value: &Value) -> Option<String> {
        let wanted = fingerprint(self.repl, value)?;
        if self.imports.is_none() {
            self.imports = Some(self.read_imports());
        }
        let statements = self.imports.as_ref()?.get(name)?;
        statements
            .iter()
            .find(|(_, given)| *given == wanted)
            .map(|(statement, _)| statement.clone())
    }

    /// What a module holds cannot be told from a value, so each `from module import …` at the top level of a snippet is
    /// run in an empty session, once, and what it binds there is noted.
    fn read_imports(&mut self) -> Imports {
        let mut snippets: Vec<(u64, String)> = self
            .repl
            .sources
            .iter()
            // (a snippet without the word has no such statement, and parsing is the greater cost)
            .filter(|(_, source)| source.contains("import"))
            .filter_map(|(snippet, _)| Some((snippet_number(snippet)?, snippet.clone())))
            .collect();
        snippets.sort_unstable_by_key(|(number, _)| Reverse(*number));
        let mut statements = Vec::new();
        let mut seen = AHashSet::new();
        for (_, snippet) in snippets {
            let Some(parsed) = self.parsed(&snippet) else {
                continue;
            };
            for statement in parsed.syntax().body.iter().rev() {
                let Stmt::ImportFrom(import) = statement else {
                    continue;
                };
                let Some(module) = import.module.as_ref().filter(|_| import.level == 0) else {
                    continue;
                };
                for alias in import.names.iter().rev() {
                    let imported = alias.name.as_str();
                    let statement = match &alias.asname {
                        Some(bound) if bound.as_str() != imported => {
                            format!("from {module} import {imported} as {bound}")
                        }
                        _ => format!("from {module} import {imported}"),
                    };
                    if seen.insert(statement.clone()) {
                        statements.push((module.to_string(), imported == "*", statement));
                    }
                }
            }
        }
        let mut imports = Imports::new();
        for (module, all, statement) in statements {
            for (name, given) in bound_by(&statement) {
                let statement = if all {
                    format!("from {module} import {name}")
                } else {
                    statement.clone()
                };
                imports.entry(name).or_default().push((statement, given));
            }
        }
        imports
    }
}

fn take(room: &mut usize, amount: usize) -> Result<(), NotData> {
    *room = room.checked_sub(amount).ok_or(NotData::TooLarge)?;
    Ok(())
}

fn text(text: &str, room: &mut usize) -> Result<MontyObject, NotData> {
    take(room, text.len())?;
    Ok(MontyObject::string(text))
}

fn bytes(bytes: &[u8], room: &mut usize) -> Result<MontyObject, NotData> {
    take(room, bytes.len())?;
    Ok(MontyObject::bytes(bytes))
}

/// What tells apart the things a module can hold that are the same in every session: its functions and types. `None`
/// for anything a session makes of its own.
fn fingerprint(repl: &MontyRepl, value: &Value) -> Option<String> {
    match value {
        Value::Builtin(_) | Value::ModuleFunction(_) | Value::Marker(_) => Some(format!("{value:?}")),
        // a function a module has that is written in Python: no snippet of the session holds its text
        Value::DefFunction(id) => {
            let function = repl.interns.get_function(*id);
            let file = repl.interns.get_filename(function.name.position.filename);
            (!repl.sources.contains_key(file))
                .then(|| format!("{file}:{}", repl.interns.get_str(function.name.name_id)))
        }
        _ => None,
    }
}

/// What `statement` binds in an empty session: each name that holds a thing with a fingerprint, with it.
fn bound_by(statement: &str) -> Vec<(String, String)> {
    let mut session = MontyRepl::new("import.py", ResourceTracker::default(), CompileOptions::default());
    if session.feed_run(statement, vec![], PrintWriter::Disabled).is_err() {
        return Vec::new();
    }
    session
        .global_names
        .iter()
        .filter_map(|(slot, name_id)| {
            let given = fingerprint(&session, session.globals.get(slot.index())?)?;
            Some((session.interns.get_str(name_id).to_owned(), given))
        })
        .collect()
}

/// The place of a snippet in the order the session was fed: `<python-input-7>` is 7.
fn snippet_number(snippet: &str) -> Option<u64> {
    snippet.strip_prefix("<python-input-")?.strip_suffix('>')?.parse().ok()
}
