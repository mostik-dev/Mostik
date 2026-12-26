//! Runs Mostik plugins (see [`mostik_plugin_api`]).
//!
//! [`Runtime::load`] checks an untrusted WebAssembly module before anything else trusts it: its
//! size, that it imports only the two host functions (no WASI: no files, network, clock or
//! environment), that it exports what the contract needs and speaks its version, and that its
//! manifest is well formed. [`Plugin::call`] runs one call in a fresh instance, with a fuel limit
//! (so a loop cannot hang the app), a memory limit and a bound on host calls; nothing of one call
//! survives into the next. [`checked_effects`] keeps only what the plugin's permissions allow.
//! What a plugin's own chat keeps and when its wake-ups come is the app's: this crate checks their
//! effects only.
//!
//! The host side of a call, the plugin's storage and what else it may ask, is the caller's
//! [`Host`]; this crate knows nothing of chats, windows or the network.

#![forbid(unsafe_code)]

mod storage;

use mostik_plugin_api::limits::{self, MAX_MESSAGE_BYTES};
use mostik_plugin_api::{
    API_VERSION, AccessRequest, Effect, HostCall, HostReply, Lang, MIN_API_VERSION, Manifest, Permission, PluginCall,
    PluginReply, ToolDecl, Writes, abi, key_ok, quoted,
};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};
use wasmi::{
    Caller, CompilationMode, Config, Engine, Extern, Linker, Memory, Module, Store, StoreLimits, StoreLimitsBuilder,
    TypedFunc, TypedResumableCall, WasmParams, WasmResults,
};

pub use storage::PluginStorage;

/// Fuel for one call in all. Fuel counts instructions, and a compiler's code shape changes the
/// count a hundredfold (wasmi charges a block's fuel when it enters it, so Go pays for whole
/// function bodies it skips): the limit that matters is the deadline, this one only bounds the
/// work of a fast machine.
pub const FUEL_PER_CALL: u64 = 2_000_000_000;
/// How long one call's own work may take: the time its host calls wait (for the network, say) is
/// the host's to bound and does not count. The fuel is given in [`FUEL_SLICE`]s and the clock
/// checked between them, so a call stops close to it whatever its instructions cost.
const CALL_DEADLINE: Duration = Duration::from_secs(3);
/// The most fuel given at a time, and the first slice of a call: the next ones are sized to take
/// about [`SLICE_TIME`], so the clock is checked as often on a slow machine or a debug build.
const FUEL_SLICE: u64 = 10_000_000;
const FIRST_SLICE: u64 = 1_000_000;
/// The smallest slice: on a slow machine or build a slice still takes about [`SLICE_TIME`].
const MIN_SLICE: u64 = 100_000;
const SLICE_TIME: Duration = Duration::from_millis(50);
/// How much of a call's deadline its history reads may move in all: a read that waits longer
/// ends the call.
pub const MAX_HOST_WAIT: Duration = Duration::from_secs(45);
/// What a module may declare: room for what Go, .NET and the rest build (Go's data segments run to
/// tens of thousands), not for a module made to make its translation slow or large.
const MAX_FUNCTIONS: u32 = 50_000;
const MAX_GLOBALS: u32 = 10_000;
const MAX_DATA_SEGMENTS: u32 = 100_000;
const MAX_ELEMENT_SEGMENTS: u32 = 10_000;
const MAX_TYPES: u32 = 10_000;
const MAX_EXPORTS: u32 = 10_000;
const MAX_IMPORTS: u32 = 64;
const MAX_LOCALS: u32 = 50_000;
const MAX_ALL_LOCALS: u32 = 2_000_000;
/// The fuel a module's start function may use when an instance is made: it cannot be given in
/// slices, and a runtime that starts itself (Go, .NET) needs a few million.
const START_FUEL: u64 = 20_000_000;
/// The most memory a plugin instance may have.
const MAX_MEMORY_BYTES: usize = 64 * 1024 * 1024;
/// The most host calls one plugin call may make.
const MAX_HOST_CALLS: u32 = 64;

/// What a plugin asks of the app while it handles a call: its storage, the chats it was granted.
/// The app checks the plugin's permissions; the runtime only passes the calls on.
pub trait Host {
    fn call(&mut self, call: HostCall) -> HostReply;
}

/// Why a module is not a plugin, or why a call failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// The module breaks the contract: size, imports, exports, manifest.
    Invalid(String),
    /// The module is built for contract version `.0`, outside [`MIN_API_VERSION`]..=[`API_VERSION`]: higher
    /// needs a newer Mostik, lower a rebuild of the plugin.
    Version(u32),
    /// The plugin used up its fuel: an endless loop or too much work.
    OutOfFuel,
    /// The call's own work took longer than its deadline.
    TimedOut,
    /// The plugin trapped, ran out of memory or answered something that is not a reply.
    Failed(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Invalid(e) => write!(f, "not a valid plugin: {e}"),
            Error::Version(v) if *v > API_VERSION => write!(
                f,
                "the plugin needs a newer Mostik (contract version {v}, this Mostik has {API_VERSION})"
            ),
            Error::Version(v) => write!(
                f,
                "the plugin is built for an older Mostik and needs a rebuild (contract version {v}, this Mostik has {API_VERSION})"
            ),
            Error::OutOfFuel => write!(f, "the plugin did too much work"),
            Error::TimedOut => write!(f, "the plugin took too long"),
            Error::Failed(e) => write!(f, "the plugin failed: {e}"),
        }
    }
}

impl std::error::Error for Error {}

/// The interpreter plugins run in: its settings. Each module loaded gets an engine of its own,
/// which goes with it: one engine for all would keep the code of every module ever loaded (an
/// install cancelled, a plugin turned on again) until Mostik exits.
#[derive(Clone)]
pub struct Runtime {
    config: Config,
    fuel: u64,
    deadline: Duration,
}

impl Default for Runtime {
    fn default() -> Self {
        Self::with_fuel(FUEL_PER_CALL)
    }
}

/// A checked plugin module and its manifest.
#[derive(Clone)]
pub struct Plugin {
    engine: Engine,
    fuel: u64,
    deadline: Duration,
    module: Module,
    /// What it is and asks for, its texts in the language it speaks now (see [`Plugin::speak`]).
    pub manifest: Manifest,
    /// The manifest in each language.
    manifests: Arc<BTreeMap<Lang, Manifest>>,
    /// SHA-256 of the module, hex: what the user approved.
    pub sha256: String,
    /// The contract version it was built for: a call or a reply of a later version than this one is not
    /// for it.
    api: u32,
}

impl Runtime {
    /// A runtime that gives each call `fuel` (tests use less than [`FUEL_PER_CALL`]).
    pub fn with_fuel(fuel: u64) -> Self {
        Self::with_limits(fuel, CALL_DEADLINE)
    }

    /// A runtime that gives each call `fuel` and `deadline`.
    pub fn with_limits(fuel: u64, deadline: Duration) -> Self {
        let mut config = Config::default();
        config.consume_fuel(true);
        // Translated when loaded, not on a function's first call: a call's fuel and time are its
        // instructions', never a translation's (a slice of fuel could not even pay for a large one).
        config.compilation_mode(CompilationMode::Eager);
        // An initializer of one instruction, not a formula: wasmi evaluates and drops one by recursion as deep
        // as it is long, so a long one would overflow the stack, which ends the whole app.
        config.wasm_extended_const(false);
        config.wasm_multi_memory(false);
        // Custom sections mean nothing to the host: not kept.
        config.ignore_custom_sections(true);
        // No stacks kept between calls: a plugin's engine holds no memory a call left.
        config.set_max_cached_stacks(0);
        // Copying and filling memory pay a unit of fuel per 8 bytes, not 64: the start function,
        // which runs on one piece of fuel, cannot copy more than a few hundred megabytes.
        config.fuel_cost(wasmi::CustomFuelCosts {
            bytes_copied_per_fuel: 8,
            fuel_per_bytes_translated: 7,
            fuel_per_bytes_validated: 2,
        });
        Self { config, fuel, deadline }
    }

    /// Checks `wasm` and reads its manifest (see the crate docs).
    pub fn load(&self, wasm: &[u8]) -> Result<Plugin, Error> {
        if wasm.len() > limits::MAX_MODULE_BYTES {
            return Err(Error::Invalid(format!(
                "the module is over {} MB",
                limits::MAX_MODULE_BYTES >> 20
            )));
        }
        shape_ok(wasm).map_err(Error::Invalid)?;
        nesting_ok(wasm).map_err(Error::Invalid)?;
        let engine = Engine::new(&self.config);
        let module = Module::new(&engine, wasm).map_err(|e| Error::Invalid(quoted(&e.to_string())))?;
        for import in module.imports() {
            let allowed = import.module() == abi::MODULE && [abi::HOST_CALL, abi::HOST_TAKE].contains(&import.name());
            if !allowed {
                return Err(Error::Invalid(format!(
                    "the module imports {}.{}: a plugin may import only {}.{} and {}.{}",
                    quoted(import.module()),
                    quoted(import.name()),
                    abi::MODULE,
                    abi::HOST_CALL,
                    abi::MODULE,
                    abi::HOST_TAKE
                )));
            }
        }
        for name in [abi::MEMORY, abi::API_VERSION, abi::ALLOC, abi::CALL] {
            if module.get_export(name).is_none() {
                return Err(Error::Invalid(format!("the module does not export {name}")));
            }
        }
        let sha256 = Sha256::digest(wasm).iter().map(|b| format!("{b:02x}")).collect();
        let mut plugin = Plugin {
            engine,
            fuel: self.fuel,
            deadline: self.deadline,
            module,
            manifest: Manifest::default(),
            manifests: Arc::default(),
            sha256,
            api: MIN_API_VERSION,
        };
        let mut manifests: BTreeMap<Lang, Manifest> = BTreeMap::new();
        for lang in Lang::ALL {
            // One instance for the version and the first manifest. The module is trusted with no
            // more in one language than in another: it is the same plugin in all of them.
            let version = manifests.is_empty();
            let (reply, told) = plugin.run_versioned(&PluginCall::Manifest { lang }, Box::new(NoHost), version)?;
            if let Some(v) = told {
                plugin.api = v;
            }
            let manifest = match reply {
                PluginReply::Manifest { manifest } => manifest,
                // Not its words: a plugin could put any text in its answer.
                _ => return Err(Error::Invalid("the module does not answer with a manifest".into())),
            };
            manifest.validate().map_err(Error::Invalid)?;
            if manifests.values().any(|m| !m.same_but_texts(&manifest)) {
                return Err(Error::Invalid(
                    "the manifest differs between languages in more than the texts the user reads".into(),
                ));
            }
            manifests.insert(lang, manifest);
        }
        plugin.manifests = Arc::new(manifests);
        plugin.speak(Lang::default());
        Ok(plugin)
    }
}

impl Plugin {
    /// The contract version the plugin was built for, between [`MIN_API_VERSION`] and [`API_VERSION`]: what
    /// the host may send it, when a later version adds a call or a reply a plugin of an earlier one cannot
    /// read.
    pub fn api(&self) -> u32 {
        self.api
    }

    /// The manifest in `lang`.
    pub fn manifest_in(&self, lang: Lang) -> &Manifest {
        self.manifests.get(&lang).unwrap_or(&self.manifest)
    }

    /// From now on [`Plugin::manifest`] is the one in `lang`.
    pub fn speak(&mut self, lang: Lang) {
        if let Some(m) = self.manifests.get(&lang) {
            self.manifest.clone_from(m);
        }
    }
}

/// The deepest blocks (`block`, `loop`, `if`, `try`) may nest in a function: translating takes
/// memory for every level, kept by the engine for as long as the plugin is loaded.
const MAX_NESTING: u32 = 10_000;
/// The largest function body.
const MAX_BODY_BYTES: usize = 256 * 1024;
/// The most parameters and results of a function or block type: a branch or call copies them all
/// when translated, and a type of a thousand results makes each one a thousand copies. Real
/// plugins have at most 18 parameters (C#) and one result.
const MAX_TYPE_PARAMS: usize = 64;
const MAX_TYPE_RESULTS: usize = 16;
/// The translation work a function and the module may ask for, counted as wasmi does it: a branch
/// copies the values its target takes, a call its parameters and results, a branch table that
/// for each of its targets, a block and its `else` the values it is entered with. Real plugins
/// ask far less (Go: 2 104 in a function, 167 795 in all).
const MAX_WORK_PER_FUNCTION: u64 = 100_000;
const MAX_WORK: u64 = 1_000_000;
/// The most table elements in all the element segments (passive ones are held while loaded).
const MAX_ELEMENTS: u64 = 200_000;

/// A block of a function body open where its operators are counted.
#[derive(Clone, Copy)]
struct Open {
    /// The values a branch to it takes: a loop's parameters, a block's results.
    takes: usize,
    /// The values it is entered with.
    params: usize,
    /// The values its end gives: its results.
    ends: usize,
    /// What its `else` costs, of an `if` that has had none yet.
    unelsed: usize,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Block,
    If,
    Loop,
}

/// Whether `wasm` asks no more of the translation than it can hold for long: no function body
/// over [`MAX_BODY_BYTES`], no blocks nested deeper than [`MAX_NESTING`], no type over
/// [`MAX_TYPE_PARAMS`] or [`MAX_TYPE_RESULTS`], no more work than [`MAX_WORK_PER_FUNCTION`] and
/// [`MAX_WORK`], no more than [`MAX_ELEMENTS`] elements. A few hundred kilobytes made to make the
/// translator copy, or nest, would hold gigabytes before the window of consent even shows. The work
/// it asks, if so.
fn nesting_ok(wasm: &[u8]) -> Result<u64, String> {
    use wasmparser::{BlockType, CompositeInnerType, ElementItems, Operator, Parser, Payload, TypeRef};
    let bad = |e: wasmparser::BinaryReaderError| format!("not a valid module: {}", quoted(&e.to_string()));
    let too_much = || Err::<u64, String>("the module asks too much of its translation".into());
    // Each type's (parameters, results), and each function's type.
    let mut types: Vec<(usize, usize)> = vec![];
    let mut functions: Vec<u32> = vec![];
    let (mut imported, mut bodies) = (0usize, 0usize);
    let (mut work, mut elements) = (0u64, 0u64);
    for payload in Parser::new(0).parse_all(wasm) {
        match payload.map_err(bad)? {
            Payload::TypeSection(reader) => {
                for group in reader {
                    for ty in group.map_err(bad)?.into_types() {
                        let shape = match &ty.composite_type.inner {
                            CompositeInnerType::Func(f) => (f.params().len(), f.results().len()),
                            _ => (0, 0),
                        };
                        if shape.0 > MAX_TYPE_PARAMS || shape.1 > MAX_TYPE_RESULTS {
                            return Err(format!(
                                "a function type of over {MAX_TYPE_PARAMS} parameters or {MAX_TYPE_RESULTS} results"
                            ));
                        }
                        types.push(shape);
                    }
                }
            }
            Payload::ImportSection(reader) => {
                for import in reader {
                    if let TypeRef::Func(ty) = import.map_err(bad)?.ty {
                        functions.push(ty);
                        imported += 1;
                    }
                }
            }
            Payload::FunctionSection(reader) => {
                for ty in reader {
                    functions.push(ty.map_err(bad)?);
                }
            }
            Payload::ElementSection(reader) => {
                for element in reader {
                    elements += u64::from(match element.map_err(bad)?.items {
                        ElementItems::Functions(items) => items.count(),
                        ElementItems::Expressions(_, items) => items.count(),
                    });
                    if elements > MAX_ELEMENTS {
                        return Err(format!("more than {MAX_ELEMENTS} table elements"));
                    }
                }
            }
            Payload::CodeSectionEntry(body) => {
                if body.range().len() > MAX_BODY_BYTES {
                    return Err(format!("a function is over {} KB", MAX_BODY_BYTES >> 10));
                }
                let shape = |ty: u32| types.get(ty as usize).copied().unwrap_or((0, 0));
                let call = |ty: u32| {
                    let (params, results) = shape(ty);
                    1 + (params + results) as u64
                };
                let opened = |ty: BlockType, kind: Kind| {
                    let (params, results) = match ty {
                        BlockType::Empty => (0, 0),
                        BlockType::Type(_) => (0, 1),
                        BlockType::FuncType(t) => shape(t),
                    };
                    Open {
                        takes: if kind == Kind::Loop { params } else { results },
                        params,
                        ends: results,
                        // An `if` that ends with no `else` has one all the same: it passes its
                        // parameters on as its results.
                        unelsed: if kind == Kind::If { params + results } else { 0 },
                    }
                };
                // The function itself is the outermost block: a branch to it takes its results.
                let own = functions.get(imported + bodies).copied().unwrap_or(0);
                bodies += 1;
                let results = shape(own).1;
                let mut open = vec![Open {
                    takes: results,
                    params: 0,
                    ends: results,
                    unelsed: 0,
                }];
                let target =
                    |open: &Vec<Open>, depth: u32| open.iter().rev().nth(depth as usize).map_or(0, |b| b.takes) as u64;
                let mut ops = body.get_operators_reader().map_err(bad)?;
                let mut here = 0u64;
                while !ops.eof() {
                    // A block is entered with its parameters: a loop copies them to where its branches
                    // go, an `if` keeps them for its `else`, which takes them up anew (and a `local.set`
                    // after it may copy each one aside). Each costs as many units as there are of them.
                    let operator = ops.read().map_err(bad)?;
                    let entered = match operator {
                        Operator::Block { blockty }
                        | Operator::TryTable {
                            try_table: wasmparser::TryTable { ty: blockty, .. },
                        }
                        | Operator::Try { blockty } => Some(opened(blockty, Kind::Block)),
                        Operator::If { blockty } => Some(opened(blockty, Kind::If)),
                        Operator::Loop { blockty } => Some(opened(blockty, Kind::Loop)),
                        _ => None,
                    };
                    let cost = if let Some(block) = entered {
                        open.push(block);
                        if open.len() as u32 > MAX_NESTING + 1 {
                            return Err(format!("a function nests blocks deeper than {MAX_NESTING}"));
                        }
                        1 + block.params as u64
                    } else {
                        match operator {
                            // Where a block ends, its results are copied to where it was entered from.
                            Operator::End => open.pop().map_or(0, |b| (b.ends + b.unelsed) as u64),
                            Operator::Else => open.last_mut().map_or(1, |b| {
                                b.unelsed = 0;
                                1 + (b.params + b.ends) as u64
                            }),
                            // A return copies the function's results, as a branch to its outermost block.
                            Operator::Return => 1 + results as u64,
                            Operator::Br { relative_depth }
                            | Operator::BrIf { relative_depth }
                            | Operator::BrOnNull { relative_depth }
                            | Operator::BrOnNonNull { relative_depth } => 1 + target(&open, relative_depth),
                            Operator::BrTable { targets } => {
                                (u64::from(targets.len()) + 1) * (1 + target(&open, targets.default()))
                            }
                            Operator::Call { function_index } | Operator::ReturnCall { function_index } => {
                                call(functions.get(function_index as usize).copied().unwrap_or(0))
                            }
                            Operator::CallIndirect { type_index, .. }
                            | Operator::ReturnCallIndirect { type_index, .. } => call(type_index),
                            _ => 0,
                        }
                    };
                    here += cost;
                    work += cost;
                    if here > MAX_WORK_PER_FUNCTION || work > MAX_WORK {
                        return too_much();
                    }
                }
            }
            _ => {}
        }
    }
    Ok(work)
}

/// Checks the sections of `wasm` before it is translated: no more functions, globals, segments
/// and types than [`MAX_FUNCTIONS`] and the rest, at most one table and one memory, and every
/// section within the module.
fn shape_ok(wasm: &[u8]) -> Result<(), String> {
    /// An unsigned LEB128 number of `b` at `i`, within `b`.
    fn leb(b: &[u8], i: &mut usize) -> Result<u32, String> {
        let (mut value, mut shift) = (0u64, 0);
        loop {
            let byte = *b.get(*i).ok_or("the module ends in a section")?;
            *i += 1;
            value |= u64::from(byte & 0x7F) << shift;
            if byte & 0x80 == 0 {
                return u32::try_from(value).map_err(|_| "a number of a section is too large".into());
            }
            shift += 7;
            if shift > 28 {
                return Err("a bad number in a section".into());
            }
        }
    }
    if wasm.len() < 8 || &wasm[..4] != b"\0asm" {
        return Err("not a WebAssembly module".into());
    }
    let mut i = 8;
    // The parameters of each type and of each function: they are locals too.
    let (mut type_params, mut function_params): (Vec<u32>, Vec<u32>) = (vec![], vec![]);
    while i < wasm.len() {
        let id = wasm[i];
        i += 1;
        let size = leb(wasm, &mut i)? as usize;
        let end = i
            .checked_add(size)
            .filter(|&e| e <= wasm.len())
            .ok_or("a section runs past the module")?;
        let section = &wasm[i..end];
        let mut at = 0;
        let (what, max) = match id {
            1 => ("types", MAX_TYPES),
            // A plugin may import two functions; a few more get their names in the error.
            2 => ("imports", MAX_IMPORTS),
            3 => ("functions", MAX_FUNCTIONS),
            4 => ("tables", 1),
            5 => ("memories", 1),
            6 => ("globals", MAX_GLOBALS),
            7 => ("exports", MAX_EXPORTS),
            9 => ("element segments", MAX_ELEMENT_SEGMENTS),
            11 => ("data segments", MAX_DATA_SEGMENTS),
            _ => ("", u32::MAX),
        };
        if max != u32::MAX && leb(section, &mut at)? > max {
            return Err(format!("the module has more than {max} {what}"));
        }
        match id {
            1 => type_params = params_of_types(section, leb)?,
            3 => {
                let mut at = 0;
                let n = leb(section, &mut at)?;
                for _ in 0..n {
                    let t = leb(section, &mut at)? as usize;
                    function_params.push(type_params.get(t).copied().unwrap_or(0));
                }
            }
            10 => locals_ok(section, &function_params, leb)?,
            _ => {}
        }
        i = end;
    }
    Ok(())
}

/// Steps over one value type: a byte, or a reference type with its heap type (signed LEB128).
fn value_type(b: &[u8], at: &mut usize) -> Result<(), String> {
    let code = *b.get(*at).ok_or("a type runs past its section")?;
    *at += 1;
    if code == 0x63 || code == 0x64 {
        loop {
            let byte = *b.get(*at).ok_or("a type runs past its section")?;
            *at += 1;
            if byte & 0x80 == 0 {
                break;
            }
        }
    }
    Ok(())
}

/// The number of parameters of each function type of a type section.
fn params_of_types(section: &[u8], leb: fn(&[u8], &mut usize) -> Result<u32, String>) -> Result<Vec<u32>, String> {
    let mut at = 0;
    let n = leb(section, &mut at)?;
    let mut params = Vec::with_capacity(n.min(MAX_TYPES) as usize);
    for _ in 0..n {
        // A function type: 0x60, then the parameter types and the result types.
        if section.get(at) != Some(&0x60) {
            return Err("a type that is not a function's".into());
        }
        at += 1;
        let p = leb(section, &mut at)?;
        for _ in 0..p {
            value_type(section, &mut at)?;
        }
        for _ in 0..leb(section, &mut at)? {
            value_type(section, &mut at)?;
        }
        params.push(p);
    }
    Ok(params)
}

/// The code section's bodies have at most [`MAX_LOCALS`] locals each, parameters included
/// (`params`, by function), and [`MAX_ALL_LOCALS`] in all: a few bytes declare thousands, which
/// every call of a body zeroes.
fn locals_ok(section: &[u8], params: &[u32], leb: fn(&[u8], &mut usize) -> Result<u32, String>) -> Result<(), String> {
    let mut at = 0;
    let bodies = leb(section, &mut at)?;
    let mut all: u64 = 0;
    for f in 0..bodies as usize {
        let size = leb(section, &mut at)? as usize;
        let end = at
            .checked_add(size)
            .filter(|&e| e <= section.len())
            .ok_or("a function body runs past its section")?;
        let body = &section[at..end];
        let mut i = 0;
        let groups = leb(body, &mut i)?;
        let mut locals = u64::from(params.get(f).copied().unwrap_or(0));
        for _ in 0..groups {
            locals += u64::from(leb(body, &mut i)?);
            // The type of the group, of one byte or more.
            value_type(body, &mut i)?;
        }
        if locals > u64::from(MAX_LOCALS) {
            return Err(format!("a function has more than {MAX_LOCALS} locals"));
        }
        all += locals;
        if all > u64::from(MAX_ALL_LOCALS) {
            return Err(format!("the module has more than {MAX_ALL_LOCALS} locals"));
        }
        at = end;
    }
    Ok(())
}

/// What a call's store holds: the limits, the host and the reply `host_take` copies next.
struct State {
    limits: StoreLimits,
    host: Box<dyn Host + Send>,
    pending: Option<Vec<u8>>,
    host_calls: u32,
    /// When the call's own work must end: no host call is answered after it, and the time a host
    /// call waits moves it, up to [`MAX_HOST_WAIT`] in all.
    deadline: Instant,
    /// How much host calls have moved the deadline.
    waited: Duration,
}

impl Plugin {
    /// Runs `call` in a fresh instance with `host` answering its host calls.
    pub fn call(&self, call: &PluginCall, host: Box<dyn Host + Send>) -> Result<PluginReply, Error> {
        self.run_call(call, host, false)
    }

    /// [`Plugin::call`]; with `version`, the instance first tells its contract version, which must
    /// be one this Mostik runs.
    fn run_call(&self, call: &PluginCall, host: Box<dyn Host + Send>, version: bool) -> Result<PluginReply, Error> {
        self.run_versioned(call, host, version).map(|(reply, _)| reply)
    }

    /// [`Plugin::run_call`], with the contract version the instance told when it was asked to.
    fn run_versioned(
        &self,
        call: &PluginCall,
        host: Box<dyn Host + Send>,
        version: bool,
    ) -> Result<(PluginReply, Option<u32>), Error> {
        let input = serde_json::to_vec(call).map_err(|e| Error::Failed(e.to_string()))?;
        if input.len() > MAX_MESSAGE_BYTES {
            return Err(Error::Failed("the call is too large".into()));
        }
        // The fuel left to the call.
        let mut budget = self.fuel;
        let (mut store, instance) = self.instantiate(host, &mut budget)?;
        let mut told = None;
        if version {
            let f = instance
                .get_typed_func::<(), i32>(&store, abi::API_VERSION)
                .map_err(|e| Error::Invalid(format!("{}: {e}", abi::API_VERSION)))?;
            let v = run_within(&mut store, &f, (), &mut budget)?;
            let v = u32::try_from(v).map_err(|_| Error::Invalid(format!("{}: below zero", abi::API_VERSION)))?;
            if !(MIN_API_VERSION..=API_VERSION).contains(&v) {
                return Err(Error::Version(v));
            }
            told = Some(v);
        }
        let memory = instance
            .get_memory(&store, abi::MEMORY)
            .ok_or_else(|| Error::Invalid("no memory".into()))?;
        let alloc = instance
            .get_typed_func::<i32, i32>(&store, abi::ALLOC)
            .map_err(|e| Error::Invalid(format!("{}: {e}", abi::ALLOC)))?;
        let run = instance
            .get_typed_func::<(i32, i32), i64>(&store, abi::CALL)
            .map_err(|e| Error::Invalid(format!("{}: {e}", abi::CALL)))?;
        let len = i32::try_from(input.len()).map_err(|_| Error::Failed("the call is too large".into()))?;
        let ptr = run_within(&mut store, &alloc, len, &mut budget)?;
        memory
            .write(&mut store, ptr as u32 as usize, &input)
            .map_err(|e| Error::Failed(format!("writing the call: {e}")))?;
        let packed = run_within(&mut store, &run, (ptr, len), &mut budget)? as u64;
        let (out, out_len) = ((packed >> 32) as usize, (packed & 0xFFFF_FFFF) as usize);
        if out_len > MAX_MESSAGE_BYTES {
            return Err(Error::Failed("the reply is too large".into()));
        }
        let bytes = memory
            .data(&store)
            .get(out..out.saturating_add(out_len))
            .ok_or_else(|| Error::Failed("the reply is outside the plugin's memory".into()))?;
        // Not serde's words: they quote the reply, which the plugin wrote.
        let reply = serde_json::from_slice(bytes)
            .map_err(|_| Error::Failed("the reply is not a reply of the contract".into()))?;
        Ok((reply, told))
    }

    fn instantiate(
        &self,
        host: Box<dyn Host + Send>,
        budget: &mut u64,
    ) -> Result<(Store<State>, wasmi::Instance), Error> {
        let limits = StoreLimitsBuilder::new()
            .memory_size(MAX_MEMORY_BYTES)
            .memories(1)
            .tables(1)
            .table_elements(100_000)
            .instances(1)
            // A growth past the limit answers -1, as WebAssembly says; trapping instead would also
            // turn a growth that waits for the next slice of fuel into a failure.
            .trap_on_grow_failure(false)
            .build();
        let mut store = Store::new(
            &self.engine,
            State {
                limits,
                host,
                pending: None,
                host_calls: 0,
                deadline: Instant::now() + self.deadline,
                waited: Duration::ZERO,
            },
        );
        store.limiter(|s| &mut s.limits);
        let given = START_FUEL.min(*budget);
        store.set_fuel(given).map_err(|e| Error::Failed(e.to_string()))?;
        let mut linker = Linker::<State>::new(&self.engine);
        linker
            .func_wrap(abi::MODULE, abi::HOST_CALL, host_call)
            .and_then(|l| l.func_wrap(abi::MODULE, abi::HOST_TAKE, host_take))
            .map_err(|e| Error::Failed(e.to_string()))?;
        let instance = linker.instantiate_and_start(&mut store, &self.module);
        *budget -= given - store.get_fuel().unwrap_or(0);
        let deadline = store.data().deadline;
        let instance = instance.map_err(|e| failure(e, deadline))?;
        if Instant::now() >= deadline {
            return Err(Error::TimedOut);
        }
        Ok((store, instance))
    }
}

/// Runs `f` with fuel given in slices out of `budget`, checking the clock between them. A slice
/// is sized to take about [`SLICE_TIME`] on this machine and build, measured on the slices before.
fn run_within<P: WasmParams, R: WasmResults>(
    store: &mut Store<State>,
    f: &TypedFunc<P, R>,
    params: P,
    budget: &mut u64,
) -> Result<R, Error> {
    let mut given = FIRST_SLICE.min(*budget);
    store.set_fuel(given).map_err(|e| Error::Failed(e.to_string()))?;
    let mut started = Instant::now();
    let mut call = f.call_resumable(&mut *store, params);
    loop {
        let spent = given - store.get_fuel().unwrap_or(0);
        *budget -= spent;
        // Host calls move the deadline by the time they waited.
        let deadline = store.data().deadline;
        match call.map_err(|e| failure(e, deadline))? {
            // Not even an answer that came in time for its last slice but past the deadline.
            TypedResumableCall::Finished(_) if Instant::now() >= deadline => return Err(Error::TimedOut),
            TypedResumableCall::Finished(result) => return Ok(result),
            TypedResumableCall::HostTrap(trap) => {
                return Err(failure(wasmi::Error::new(trap.host_error().to_string()), deadline));
            }
            TypedResumableCall::OutOfFuel(more) => {
                let now = Instant::now();
                if now >= deadline {
                    return Err(Error::TimedOut);
                }
                // A block is paid for as it is entered, whole: a slice smaller than one could not
                // go on at all.
                if *budget < more.required_fuel() {
                    return Err(Error::OutOfFuel);
                }
                let took = now.duration_since(started).as_secs_f64().max(1e-4);
                // About SLICE_TIME, or the time left if less. At most twice the last: a plugin
                // cannot earn a large slice with cheap instructions and then spend it on costly ones.
                let target = SLICE_TIME.min(deadline - now).as_secs_f64();
                let next = ((spent as f64 * target / took) as u64).min(spent.saturating_mul(2));
                given = next.clamp(MIN_SLICE, FUEL_SLICE).max(more.required_fuel()).min(*budget);
                store.set_fuel(given).map_err(|e| Error::Failed(e.to_string()))?;
                started = now;
                call = more.resume(&mut *store);
            }
        }
    }
}

/// `host_call(ptr, len) -> len`: reads a [`HostCall`], asks the [`Host`], keeps the reply.
fn host_call(mut caller: Caller<'_, State>, ptr: i32, len: i32) -> Result<i32, wasmi::Error> {
    let state = caller.data_mut();
    state.host_calls += 1;
    if state.host_calls > MAX_HOST_CALLS {
        return Err(wasmi::Error::new("too many host calls"));
    }
    if Instant::now() >= state.deadline {
        return Err(wasmi::Error::new("out of time"));
    }
    let len = len as u32 as usize;
    if len > MAX_MESSAGE_BYTES {
        return Err(wasmi::Error::new("host call too large"));
    }
    let memory = memory_of(&caller)?;
    let start = ptr as u32 as usize;
    let request = memory
        .data(&caller)
        .get(start..start.saturating_add(len))
        .ok_or_else(|| wasmi::Error::new("host call outside memory"))?
        .to_vec();
    let started = Instant::now();
    let (reply, waits) = match serde_json::from_slice::<HostCall>(&request) {
        Ok(call) => {
            // Only reading chats and their files waits for the network; the rest is the plugin's own time.
            let waits = matches!(
                call,
                HostCall::ReadHistory { .. }
                    | HostCall::ReadThread { .. }
                    | HostCall::Search { .. }
                    | HostCall::Members { .. }
                    | HostCall::ReadFile { .. }
            );
            (caller.data_mut().host.call(call), waits)
        }
        Err(e) => (
            HostReply::Denied {
                reason: format!("bad host call: {e}"),
            },
            false,
        ),
    };
    let state = caller.data_mut();
    if waits {
        let more = started.elapsed().min(MAX_HOST_WAIT.saturating_sub(state.waited));
        state.waited += more;
        state.deadline += more;
    }
    let mut out = serde_json::to_vec(&reply).map_err(|e| wasmi::Error::new(e.to_string()))?;
    if out.len() > MAX_MESSAGE_BYTES {
        out = serde_json::to_vec(&HostReply::Denied {
            reason: "the reply is too large".into(),
        })
        .map_err(|e| wasmi::Error::new(e.to_string()))?;
    }
    let n = out.len() as i32;
    caller.data_mut().pending = Some(out);
    Ok(n)
}

/// `host_take(ptr)`: copies the reply of the last `host_call` to `ptr`.
fn host_take(mut caller: Caller<'_, State>, ptr: i32) -> Result<(), wasmi::Error> {
    let out = caller
        .data_mut()
        .pending
        .take()
        .ok_or_else(|| wasmi::Error::new("no host reply to take"))?;
    let memory = memory_of(&caller)?;
    memory
        .write(&mut caller, ptr as u32 as usize, &out)
        .map_err(|e| wasmi::Error::new(e.to_string()))
}

fn memory_of(caller: &Caller<'_, State>) -> Result<Memory, wasmi::Error> {
    match caller.get_export(abi::MEMORY) {
        Some(Extern::Memory(m)) => Ok(m),
        _ => Err(wasmi::Error::new("no memory export")),
    }
}

/// What a failed call or start was: past the deadline it is the time, whatever trapped.
fn failure(e: wasmi::Error, deadline: Instant) -> Error {
    if Instant::now() >= deadline {
        Error::TimedOut
    } else if e.as_trap_code() == Some(wasmi::TrapCode::OutOfFuel) {
        Error::OutOfFuel
    } else {
        Error::Failed(quoted(&e.to_string()))
    }
}

/// The host of the manifest call: nothing is allowed while a plugin is being checked.
struct NoHost;

impl Host for NoHost {
    fn call(&mut self, _call: HostCall) -> HostReply {
        HostReply::Denied {
            reason: "not while loading".into(),
        }
    }
}

/// The effects of a reply the plugin's manifest allows, as they are carried out: at most
/// [`limits::MAX_EFFECTS`], each with its permission, texts within their lengths and with nothing
/// hidden in them ([`mostik_plugin_api::text_problem`]), links only `http` and `https`. One bad
/// effect makes the whole reply an error: half a reply could mislead more than none. A draft and a
/// message of the plugin's own chat lose the spaces at the ends of their lines: they show nothing, so
/// they could only carry something.
pub fn checked_effects(manifest: &Manifest, effects: Vec<Effect>) -> Result<Vec<Effect>, String> {
    if effects.len() > limits::MAX_EFFECTS {
        return Err(format!("more than {} effects", limits::MAX_EFFECTS));
    }
    // One link a reply: windows one after another, in the place of the one just answered, would
    // take a click meant for the first.
    if effects.iter().filter(|e| matches!(e, Effect::OpenLink { .. })).count() > 1 {
        return Err("more than one link to open in a reply".into());
    }
    // One turn of an agent a reply: each is a program run on the user's computer.
    if effects.iter().filter(|e| matches!(e, Effect::Ask { .. })).count() > 1 {
        return Err("more than one question to an agent in a reply".into());
    }
    effects
        .into_iter()
        .map(|effect| match effect {
            Effect::Draft { text } => {
                need(manifest, Permission::Drafts)?;
                let text = checked_own_words(&text, limits::MAX_DRAFT).map_err(|e| format!("bad draft: {e}"))?;
                Ok(Effect::Draft { text })
            }
            Effect::Notice { text } => {
                need(manifest, Permission::Notices)?;
                if text.trim().is_empty() || text.chars().count() > limits::MAX_NOTICE {
                    return Err("bad notice".into());
                }
                if let Some(problem) = mostik_plugin_api::text_problem(&text, false) {
                    return Err(format!("bad notice: {problem}"));
                }
                Ok(Effect::Notice { text })
            }
            Effect::OpenLink { url } => {
                need(manifest, Permission::OpenLinks)?;
                let link = checked_link(&url).map_err(|e| format!("bad link: {e}"))?;
                Ok(Effect::OpenLink { url: link.url })
            }
            Effect::Post { key, text } => {
                need(manifest, Permission::Chat)?;
                if let Some(key) = key.as_deref().filter(|k| !key_ok(k)) {
                    return Err(format!("bad key of a message {}", quoted(key)));
                }
                Ok(Effect::Post {
                    key,
                    text: checked_post(&text).map_err(|e| format!("bad message: {e}"))?,
                })
            }
            Effect::Unpost { key } => {
                need(manifest, Permission::Chat)?;
                if !key_ok(&key) {
                    return Err(format!("bad key of a message {}", quoted(&key)));
                }
                Ok(Effect::Unpost { key })
            }
            Effect::Wake { tag, at } => {
                need(manifest, Permission::Wake)?;
                if !key_ok(&tag) {
                    return Err(format!("bad tag of a wake-up {}", quoted(&tag)));
                }
                Ok(Effect::Wake { tag, at })
            }
            Effect::Unwake { tag } => {
                need(manifest, Permission::Wake)?;
                if !key_ok(&tag) {
                    return Err(format!("bad tag of a wake-up {}", quoted(&tag)));
                }
                Ok(Effect::Unwake { tag })
            }
            Effect::Ask {
                conversation,
                title,
                prompt,
                whole,
                shown,
                system,
                draft,
            } => {
                need(manifest, Permission::Agents)?;
                if draft {
                    need(manifest, Permission::Drafts)?;
                }
                if !key_ok(&conversation) {
                    return Err(format!("bad conversation {}", quoted(&conversation)));
                }
                let title = match title {
                    Some(t) if t.trim().is_empty() || t.chars().count() > limits::MAX_TITLE || t.contains('\n') => {
                        return Err("bad title of a conversation".into());
                    }
                    Some(t) => match mostik_plugin_api::text_problem(&t, false) {
                        Some(problem) => return Err(format!("bad title of a conversation: {problem}")),
                        None => Some(t),
                    },
                    None => None,
                };
                // What goes to the agent is the agent's to read: only its length is checked. What is shown is
                // checked as a message of the chat.
                let long = |p: &str| p.trim().is_empty() || p.chars().count() > limits::MAX_ASK;
                if long(&prompt) || whole.as_deref().is_some_and(long) {
                    return Err(format!("the question is empty, or over {} characters", limits::MAX_ASK));
                }
                if system
                    .as_deref()
                    .is_some_and(|s| s.chars().count() > limits::MAX_ASK_SYSTEM)
                {
                    return Err(format!(
                        "the system prompt is over {} characters",
                        limits::MAX_ASK_SYSTEM
                    ));
                }
                let shown = shown
                    .map(|t| checked_post(&t).map_err(|e| format!("bad message: {e}")))
                    .transpose()?;
                Ok(Effect::Ask {
                    conversation,
                    title,
                    prompt,
                    whole,
                    shown,
                    system,
                    draft,
                })
            }
        })
        .collect()
}

/// A message of a plugin's own chat: plain text within its length, with nothing hidden in it, without the
/// spaces at the ends of its lines. Only shown, in a chat that says whose it is.
pub fn checked_post(text: &str) -> Result<String, String> {
    let text: String = text.lines().map(str::trim_end).collect::<Vec<_>>().join("\n");
    if text.trim().is_empty() || text.chars().count() > limits::MAX_POST {
        return Err(format!("empty, or over {} characters", limits::MAX_POST));
    }
    match mostik_plugin_api::text_problem(&text, true) {
        Some(problem) => Err(problem),
        None => Ok(text),
    }
}

/// The text of a message a tool writes, as a draft is checked: `tool` of `manifest` says it writes, and
/// the plugin may.
pub fn checked_message(manifest: &Manifest, tool: &ToolDecl, text: &str) -> Result<String, String> {
    match tool.writes {
        Some(Writes::Message) => need(manifest, Permission::SendMessages)?,
        Some(Writes::Draft) => need(manifest, Permission::Drafts)?,
        None => return Err(format!("the tool {} does not say it writes", tool.name)),
    }
    checked_own_words(text, limits::MAX_OUTGOING).map_err(|e| format!("the text: {e}"))
}

/// What a tool asks the user for: `tool` of `manifest` says it asks, and the plugin may have that. Its words are
/// on one line each, with nothing hidden.
pub fn checked_access(manifest: &Manifest, tool: &ToolDecl, request: AccessRequest) -> Result<AccessRequest, String> {
    if !tool.asks_access {
        return Err(format!("the tool {} does not say it asks for access", tool.name));
    }
    need(manifest, Permission::AskAccess)?;
    if request.read {
        need(manifest, Permission::ReadChats)?;
    }
    if request.write {
        need(manifest, Permission::SendMessages)?;
    }
    if !request.read && !request.write {
        return Err("a request for nothing: neither to read nor to write".into());
    }
    let words = |what: &str, s: &str, most: usize| {
        let s = s.trim();
        if s.is_empty() || s.chars().count() > most {
            return Err(format!("{what}: empty, or over {most} characters"));
        }
        match mostik_plugin_api::text_problem(s, false) {
            Some(problem) => Err(format!("{what}: {problem}")),
            None => Ok(s.to_owned()),
        }
    };
    Ok(AccessRequest {
        looking_for: words("what it looks for", &request.looking_for, limits::MAX_LOOKING_FOR)?,
        why: words("why", &request.why, limits::MAX_WHY)?,
        ..request
    })
}

/// A text that may go out as the user's own words, without the spaces at the ends of its lines.
fn checked_own_words(text: &str, most: usize) -> Result<String, String> {
    let text: String = text.lines().map(str::trim_end).collect::<Vec<_>>().join("\n");
    if text.trim().is_empty() || text.chars().count() > most {
        return Err(format!("empty, or over {most} characters"));
    }
    if let Some(problem) = mostik_plugin_api::draft_problem(&text) {
        return Err(problem);
    }
    // No link markup at all, in code or not: a caption hides the address, a title in quotes hides a
    // text, and Mostik's editor, its feed and other clients do not all read code blocks the same way.
    // Addresses are written as they are.
    if text.contains("](") {
        return Err("a link written as [caption](address); write the address itself".into());
    }
    // A tab takes the spaces before it up to its stop: which of the ways is written shows the same, in
    // code too.
    if text.contains('\t') {
        return Err("a tab; indent with spaces".into());
    }
    Ok(text)
}

/// The text of a tool's answer as the agent gets it: cleaned of hidden characters, within its
/// length. A longer one is refused, not cut: an agent would take a part for the whole.
pub fn checked_tool_text(manifest: &Manifest, text: &str) -> Result<String, String> {
    need(manifest, Permission::Tools)?;
    if text.chars().count() > limits::MAX_TOOL_TEXT {
        return Err(format!("the answer is over {} characters", limits::MAX_TOOL_TEXT));
    }
    let text = mostik_plugin_api::cleaned(text, true, limits::MAX_TOOL_TEXT);
    if text.trim().is_empty() {
        return Err("an empty answer".into());
    }
    Ok(text)
}

fn need(manifest: &Manifest, p: Permission) -> Result<(), String> {
    if manifest.has(p) {
        Ok(())
    } else {
        Err(format!("the plugin has no {p:?} permission"))
    }
}

/// The fingerprint of minisign key `publisher`, when it is one: the start of the SHA-256 of its
/// Ed25519 key, 32 hex digits in groups of four. Not minisign's own key ID: those 8 bytes are any
/// the key's maker chose, so another key could carry a publisher's ID.
pub fn publisher_id(publisher: &str) -> Option<String> {
    use base64::Engine;
    let bin = base64::engine::general_purpose::STANDARD.decode(publisher).ok()?;
    (bin.len() == 42 && bin[..2] == *b"Ed").then(|| {
        let hash = Sha256::digest(&bin[10..42]);
        let hex: Vec<String> = hash[..16]
            .chunks(2)
            .map(|p| format!("{:02X}{:02X}", p[0], p[1]))
            .collect();
        hex.join(" ")
    })
}

/// Checks that `signature` (the text of a `.minisig` file) signs `wasm` by minisign key
/// `publisher`; returns the key's fingerprint ([`publisher_id`]).
pub fn verify_publisher(wasm: &[u8], publisher: &str, signature: &str) -> Result<String, String> {
    let key = minisign_verify::PublicKey::from_base64(publisher).map_err(|e| format!("the publisher key: {e}"))?;
    let signature = minisign_verify::Signature::decode(signature).map_err(|e| format!("the signature: {e}"))?;
    key.verify(wasm, &signature, false)
        .map_err(|e| format!("the signature does not match: {e}"))?;
    publisher_id(publisher).ok_or_else(|| "the publisher key".into())
}

/// A link a plugin may ask to open, as it will be opened and shown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Link {
    /// The whole address as the browser gets it: the host in ASCII (punycode), the rest
    /// percent-encoded where needed.
    pub url: String,
    /// The host in ASCII, with its port when it is not the scheme's own.
    pub host: String,
    /// The host as its letters read, when it is an international name (`xn--…` in ASCII).
    pub unicode_host: Option<String>,
    /// Plain `http`: the page and what is sent to it go unencrypted.
    pub insecure: bool,
}

/// The link a plugin asks to open, when it may be opened: an absolute `http` or `https` address
/// of printable characters, parsed as a browser parses it, with a named host that is not this
/// machine or its network: no IP address in any notation (`127.0.0.1`, `2130706433`, `[::1]`,
/// the cloud's `169.254.169.254`), no `localhost` or single-label name, no `.local`-like
/// suffix, no user name or password, and no host label that mixes Latin, Cyrillic and Greek.
pub fn checked_link(raw: &str) -> Result<Link, String> {
    if raw.len() > limits::MAX_URL {
        return Err("the link is too long".into());
    }
    if raw.chars().any(char::is_whitespace) || mostik_plugin_api::text_problem(raw, false).is_some() {
        return Err("the link has spaces or hidden characters".into());
    }
    let lower = raw.to_ascii_lowercase();
    if !lower.starts_with("https://") && !lower.starts_with("http://") {
        return Err("only http and https links open".into());
    }
    let url = url::Url::parse(raw).map_err(|e| format!("not a link: {e}"))?;
    // As it opens: percent-encoding may make it several times longer than it was written.
    if url.as_str().len() > limits::MAX_URL {
        return Err("the link is too long".into());
    }
    if !matches!(url.scheme(), "http" | "https") {
        return Err("only http and https links open".into());
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err("a link with a user name or password".into());
    }
    let domain = match url.host() {
        Some(url::Host::Domain(d)) => d.to_owned(),
        Some(url::Host::Ipv4(_) | url::Host::Ipv6(_)) => return Err(mostik_plugin_api::LINK_TO_IP.into()),
        None => return Err("a link without a host".into()),
    };
    // One trailing dot is the same host; an empty label is no host a browser reaches as named.
    let domain = domain.strip_suffix('.').unwrap_or(&domain);
    if domain.split('.').any(str::is_empty) {
        return Err("a link without a proper host name".into());
    }
    let local = [
        "localhost",
        "localdomain",
        "local",
        "internal",
        "lan",
        "home",
        "intranet",
        "corp",
        "arpa",
        "test",
        "invalid",
    ];
    // Services whose names lead back to an address the name spells or to this machine. A name
    // cannot be resolved before the user agrees (the lookup itself would carry it out), so names
    // of other such services, and any name whose owner points it here, cannot all be told.
    let loopback_dns = [
        "nip.io",
        "sslip.io",
        "xip.io",
        "localtest.me",
        "lvh.me",
        "vcap.me",
        "lacolhost.com",
        "fbi.com",
        "localho.st",
        "traefik.me",
    ];
    let suffix_of = |s: &str| domain == s || domain.ends_with(&format!(".{s}"));
    let tld = domain.rsplit('.').next().unwrap_or_default();
    if !domain.contains('.') || local.contains(&tld) || loopback_dns.iter().any(|s| suffix_of(s)) {
        return Err(mostik_plugin_api::LINK_TO_OWN_NETWORK.into());
    }
    let unicode_host = international_name(domain)?;
    let host = match url.port() {
        Some(port) => format!("{domain}:{port}"),
        None => domain.to_owned(),
    };
    Ok(Link {
        url: url.as_str().to_owned(),
        host,
        unicode_host,
        insecure: url.scheme() == "http",
    })
}

/// The international form of `domain` (ASCII, as a URL holds it) when it has one, or why it is not
/// to be shown: broken punycode, a label that mixes alphabets, hidden characters or marks, a label
/// wholly in letters that read as Latin ones (`аррӏе.com`, Lisu `ꓮꓑꓑꓡꓰ.com`) under a top level of
/// another script.
fn international_name(domain: &str) -> Result<Option<String>, String> {
    let unicode_host = match domain.split('.').any(|l| l.starts_with("xn--")) {
        false => None,
        true => match idna::domain_to_unicode(domain) {
            (unicode, Ok(())) => Some(unicode),
            (_, Err(_)) => return Err("a host name in a broken international form".into()),
        },
    };
    if let Some(unicode) = &unicode_host {
        // Each label as a whole: a hyphen does not part `yandex-со`.
        if unicode.split('.').any(mostik_plugin_api::mixed_scripts) {
            return Err("a host name that mixes alphabets".into());
        }
        // Nor a sign, or what reads as one that ends a name: `yandex.ruノlogin.example` reads as
        // `yandex.ru/login`.
        if unicode.split('.').any(mostik_plugin_api::sign_in_label) {
            return Err("a host name with a sign that reads as part of an address".into());
        }
        // Nor a part written wholly in letters that read as Latin ones (`аррӏе.com`): the window
        // would show it as the name it imitates. Not under a top level of the same script (`.рф`),
        // where a name is not taken for a Latin one.
        let top = unicode.rsplit('.').next().unwrap_or_default();
        let own_top = |label: &str| !top.is_ascii() && mostik_plugin_api::one_script(label, top);
        if unicode
            .split('.')
            .any(|label| mostik_plugin_api::reads_as_latin(label) && !own_top(label))
        {
            return Err("a host name in letters that read as Latin ones".into());
        }
        if mostik_plugin_api::text_problem(unicode, false).is_some() {
            return Err("a host name with hidden characters or marks".into());
        }
    }
    Ok(unicode_host)
}

/// Why a link written in a draft (a bare `http(s)://` address the message will show as a link)
/// is not to go out: its site's name written to pass for another (see [`international_name`]).
/// Addresses of IPs or this network may: the address is shown as it is.
pub fn draft_link_problem(raw: &str) -> Option<String> {
    // Its host as written is the host it goes to: no user name or password before an `@`
    // (`https://telemost.yandex.ru@evil.example/`), no `\` or percent-encoding that the browser
    // reads otherwise than the reader does. Checked as written, before the address is read.
    let written = raw.split_once("://").map_or(raw, |(_, rest)| rest);
    let written = written.split(['/', '?', '#']).next().unwrap_or(written);
    if written.contains(['@', '\\', '%']) {
        return Some("a link whose site is not the one it starts with".into());
    }
    // One that does not read as an address at all is no link to show: a client could cut it
    // where it reads one.
    let Ok(url) = url::Url::parse(raw) else {
        return Some("a link that does not read as an address".into());
    };
    if !url.username().is_empty() || url.password().is_some() {
        return Some("a link whose site is not the one it starts with".into());
    }
    let Some(url::Host::Domain(domain)) = url.host() else {
        return None;
    };
    international_name(domain.strip_suffix('.').unwrap_or(domain)).err()
}

/// Whether a plugin may ask to open `url` (see [`checked_link`]).
pub fn link_ok(url: &str) -> bool {
    checked_link(url).is_ok()
}

#[cfg(test)]
mod tests;
