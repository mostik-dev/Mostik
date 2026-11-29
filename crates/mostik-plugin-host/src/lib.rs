//! Runs Mostik plugins (see [`mostik_plugin_api`]).
//!
//! [`Runtime::load`] checks an untrusted WebAssembly module before anything else trusts it: its
//! size, that it imports only the two host functions (no WASI: no files, network, clock or
//! environment), that it exports what the contract needs and speaks its version, and that its
//! manifest is well formed. [`Plugin::call`] runs one call in a fresh instance, with a fuel limit
//! (so a loop cannot hang the app), a memory limit and a bound on host calls; nothing of one call
//! survives into the next. [`checked_effects`] keeps only what the plugin's permissions allow.
//!
//! The host side of a call, the plugin's storage and what else it may ask, is the caller's
//! [`Host`]; this crate knows nothing of chats, windows or the network.

#![forbid(unsafe_code)]

mod storage;

use mostik_plugin_api::limits::{self, MAX_MESSAGE_BYTES};
use mostik_plugin_api::{API_VERSION, Effect, HostCall, HostReply, Manifest, Permission, PluginCall, PluginReply, abi};
use sha2::{Digest, Sha256};
use wasmi::{Caller, Config, Engine, Extern, Linker, Memory, Module, Store, StoreLimits, StoreLimitsBuilder};

pub use storage::PluginStorage;

/// Fuel for one call: enough for real work on messages of the allowed size, and a plugin stuck in
/// a loop stops within about a second.
pub const FUEL_PER_CALL: u64 = 300_000_000;
/// The most memory a plugin instance may have.
pub const MAX_MEMORY_BYTES: usize = 32 * 1024 * 1024;
/// The most host calls one plugin call may make.
pub const MAX_HOST_CALLS: u32 = 64;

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
    /// The module is built for contract version `.0`, not [`API_VERSION`]: higher needs a newer
    /// Mostik, lower a rebuild of the plugin.
    Version(u32),
    /// The plugin used up its fuel: an endless loop or too much work.
    OutOfFuel,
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
            Error::OutOfFuel => write!(f, "the plugin took too long"),
            Error::Failed(e) => write!(f, "the plugin failed: {e}"),
        }
    }
}

impl std::error::Error for Error {}

/// The interpreter all plugins run in.
#[derive(Clone)]
pub struct Runtime {
    engine: Engine,
    fuel: u64,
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
    module: Module,
    pub manifest: Manifest,
    /// SHA-256 of the module, hex: what the user approved.
    pub sha256: String,
}

impl Runtime {
    /// A runtime that gives each call `fuel` (tests use less than [`FUEL_PER_CALL`]).
    pub fn with_fuel(fuel: u64) -> Self {
        let mut config = Config::default();
        config.consume_fuel(true);
        Self {
            engine: Engine::new(&config),
            fuel,
        }
    }

    /// Checks `wasm` and reads its manifest (see the crate docs).
    pub fn load(&self, wasm: &[u8]) -> Result<Plugin, Error> {
        if wasm.len() > limits::MAX_MODULE_BYTES {
            return Err(Error::Invalid(format!(
                "the module is over {} MB",
                limits::MAX_MODULE_BYTES >> 20
            )));
        }
        let module = Module::new(&self.engine, wasm).map_err(|e| Error::Invalid(e.to_string()))?;
        for import in module.imports() {
            let allowed = import.module() == abi::MODULE && [abi::HOST_CALL, abi::HOST_TAKE].contains(&import.name());
            if !allowed {
                return Err(Error::Invalid(format!(
                    "the module imports {}.{}: a plugin may import only {}.{} and {}.{}",
                    import.module(),
                    import.name(),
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
            engine: self.engine.clone(),
            fuel: self.fuel,
            module,
            manifest: Manifest {
                id: String::new(),
                name: String::new(),
                version: String::new(),
                description: String::new(),
                permissions: vec![],
                commands: vec![],
                message_actions: vec![],
                settings: vec![],
            },
            sha256,
        };
        let version = plugin.api_version()?;
        if version != API_VERSION {
            return Err(Error::Version(version));
        }
        let manifest = match plugin.call(&PluginCall::Manifest, Box::new(NoHost))? {
            PluginReply::Manifest { manifest } => manifest,
            other => return Err(Error::Invalid(format!("no manifest: {other:?}"))),
        };
        manifest.validate().map_err(Error::Invalid)?;
        plugin.manifest = manifest;
        Ok(plugin)
    }
}

/// What a call's store holds: the limits, the host and the reply `host_take` copies next.
struct State {
    limits: StoreLimits,
    host: Box<dyn Host + Send>,
    pending: Option<Vec<u8>>,
    host_calls: u32,
}

impl Plugin {
    /// Runs `call` in a fresh instance with `host` answering its host calls.
    pub fn call(&self, call: &PluginCall, host: Box<dyn Host + Send>) -> Result<PluginReply, Error> {
        let input = serde_json::to_vec(call).map_err(|e| Error::Failed(e.to_string()))?;
        if input.len() > MAX_MESSAGE_BYTES {
            return Err(Error::Failed("the call is too large".into()));
        }
        let (mut store, instance) = self.instantiate(host)?;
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
        let ptr = alloc.call(&mut store, len).map_err(failure)?;
        memory
            .write(&mut store, ptr as u32 as usize, &input)
            .map_err(|e| Error::Failed(format!("writing the call: {e}")))?;
        let packed = run.call(&mut store, (ptr, len)).map_err(failure)? as u64;
        let (out, out_len) = ((packed >> 32) as usize, (packed & 0xFFFF_FFFF) as usize);
        if out_len > MAX_MESSAGE_BYTES {
            return Err(Error::Failed("the reply is too large".into()));
        }
        let bytes = memory
            .data(&store)
            .get(out..out.saturating_add(out_len))
            .ok_or_else(|| Error::Failed("the reply is outside the plugin's memory".into()))?;
        serde_json::from_slice(bytes).map_err(|e| Error::Failed(format!("the reply does not parse: {e}")))
    }

    fn api_version(&self) -> Result<u32, Error> {
        let (mut store, instance) = self.instantiate(Box::new(NoHost))?;
        let f = instance
            .get_typed_func::<(), i32>(&store, abi::API_VERSION)
            .map_err(|e| Error::Invalid(format!("{}: {e}", abi::API_VERSION)))?;
        f.call(&mut store, ()).map(|v| v as u32).map_err(failure)
    }

    fn instantiate(&self, host: Box<dyn Host + Send>) -> Result<(Store<State>, wasmi::Instance), Error> {
        let limits = StoreLimitsBuilder::new()
            .memory_size(MAX_MEMORY_BYTES)
            .memories(1)
            .tables(1)
            .table_elements(100_000)
            .instances(1)
            .trap_on_grow_failure(true)
            .build();
        let mut store = Store::new(
            &self.engine,
            State {
                limits,
                host,
                pending: None,
                host_calls: 0,
            },
        );
        store.limiter(|s| &mut s.limits);
        store.set_fuel(self.fuel).map_err(|e| Error::Failed(e.to_string()))?;
        let mut linker = Linker::<State>::new(&self.engine);
        linker
            .func_wrap(abi::MODULE, abi::HOST_CALL, host_call)
            .and_then(|l| l.func_wrap(abi::MODULE, abi::HOST_TAKE, host_take))
            .map_err(|e| Error::Failed(e.to_string()))?;
        let instance = linker
            .instantiate_and_start(&mut store, &self.module)
            .map_err(failure)?;
        Ok((store, instance))
    }
}

/// `host_call(ptr, len) -> len`: reads a [`HostCall`], asks the [`Host`], keeps the reply.
fn host_call(mut caller: Caller<'_, State>, ptr: i32, len: i32) -> Result<i32, wasmi::Error> {
    let state = caller.data_mut();
    state.host_calls += 1;
    if state.host_calls > MAX_HOST_CALLS {
        return Err(wasmi::Error::new("too many host calls"));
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
    let reply = match serde_json::from_slice::<HostCall>(&request) {
        Ok(call) => caller.data_mut().host.call(call),
        Err(e) => HostReply::Denied {
            reason: format!("bad host call: {e}"),
        },
    };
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

fn failure(e: wasmi::Error) -> Error {
    if e.as_trap_code() == Some(wasmi::TrapCode::OutOfFuel) {
        Error::OutOfFuel
    } else {
        Error::Failed(e.to_string())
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
/// effect makes the whole reply an error: half a reply could mislead more than none. A draft loses
/// the spaces at the ends of its lines: they show nothing, so they could only carry something.
pub fn checked_effects(manifest: &Manifest, effects: Vec<Effect>) -> Result<Vec<Effect>, String> {
    if effects.len() > limits::MAX_EFFECTS {
        return Err(format!("more than {} effects", limits::MAX_EFFECTS));
    }
    effects
        .into_iter()
        .map(|effect| match effect {
            Effect::Draft { text } => {
                need(manifest, Permission::Drafts)?;
                let text: String = text.lines().map(str::trim_end).collect::<Vec<_>>().join("\n");
                if text.trim().is_empty() || text.chars().count() > limits::MAX_DRAFT {
                    return Err("bad draft".into());
                }
                if let Some(problem) = mostik_plugin_api::text_problem(&text, true) {
                    return Err(format!("bad draft: {problem}"));
                }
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
                if !link_ok(&url) {
                    return Err("bad link".into());
                }
                Ok(Effect::OpenLink { url })
            }
        })
        .collect()
}

fn need(manifest: &Manifest, p: Permission) -> Result<(), String> {
    if manifest.has(p) {
        Ok(())
    } else {
        Err(format!("the plugin has no {p:?} permission"))
    }
}

/// An absolute `http` or `https` link with a host, of printable characters only.
pub fn link_ok(url: &str) -> bool {
    let rest = url.strip_prefix("https://").or_else(|| url.strip_prefix("http://"));
    let Some(rest) = rest else { return false };
    let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
    url.len() <= limits::MAX_URL
        && !host.is_empty()
        && !host.contains('@')
        && url.chars().all(|c| !c.is_whitespace() && !mostik_plugin_api::hidden(c))
}

#[cfg(test)]
mod tests;
