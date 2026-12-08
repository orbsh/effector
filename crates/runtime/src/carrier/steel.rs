//! Steel (Scheme) carrier. Zero-ambiguity S-expressions; the natural fit for
//! AI-generated operation code.

use super::{ExecResult, HostBridge};
use serde_json::Value;
use steel::steel_vm::engine::Engine;
use steel::steel_vm::register_fn::RegisterFn;
use steel::SteelVal;

/// Adapter: the bridge's four byte-level closures (host-owned engine,
/// ADR-0037 4.16a) behind okm-steel's `Engine` trait (re-exported from
/// okm-entry — the single source shared with okm-python). The trait's
/// signature is byte-for-byte the closure shapes — this arm exists to
/// satisfy the trait, no translation happens.
struct ClosureEngine(std::sync::Arc<super::StorageEngineFns>);

impl okm_steel::okm_entry::Engine for ClosureEngine {
    fn put(&self, key: Vec<u8>, value: Vec<u8>) -> Result<(), String> {
        (self.0.put)(key, value)
    }
    fn get(&self, key: &[u8]) -> Result<Option<Vec<u8>>, String> {
        (self.0.get)(key)
    }
    fn del(&self, key: &[u8]) -> Result<(), String> {
        (self.0.del)(key)
    }
    fn scan_range(&self, begin: &[u8], end: Option<&[u8]>) -> Result<Vec<Vec<u8>>, String> {
        (self.0.scan_range)(begin, end)
    }
}

/// Resident steel executor: one VM per booth instance. The source runs ONCE
/// at load (with the `on` collector bound and handlers bound under event
/// names); every later call addresses a handler by name in the SAME VM —
/// definitions, `define`s and other top-level state persist across calls.
/// Drop = VM gone.
pub struct SteelExecutor {
    engine: Engine,
}

unsafe impl Send for SteelExecutor {}

impl SteelExecutor {
    pub fn new(host: Option<&HostBridge>) -> anyhow::Result<Self> {
        let mut engine = Engine::new();
        register_host(&mut engine, host);
        // Storage injection (ADR-0037 §1, Phase 4.16b): one Collection
        // per declared entry over the HOST's engine, registered in the
        // per-VM registry the six script fns read by NAME
        // (`(collection-merge! "Counters" ...)` — fixed fn names because
        // steel resolves free identifiers at define-compile time; see
        // okm-steel's collection.rs for the introspection-stub
        // rationale). Drop the executor, drop its collections.
        if let Some(slot) = host.and_then(|b| b.storage.as_ref()) {
            let reg = okm_steel::collection::StorageRegistry::default();
            let byte_engine: std::sync::Arc<dyn okm_steel::okm_entry::Engine> =
                std::sync::Arc::new(ClosureEngine(slot.engine.clone()));
            for coll in &slot.collections {
                // A failed inject is a DECLARATION error (bad entry
                // data) — the executor never starts, the same shape the
                // python carrier's load errors with (the caller turns
                // it into an instance error).
                reg.inject(byte_engine.clone(), &coll.name, &coll.entry, slot.ns)
                    .map_err(|e| anyhow::anyhow!("steel inject {}: {e}", coll.name))?;
            }
            reg.register_into(&mut engine);
        }
        register_on_collector(&mut engine);
        // ctx.on (ADR-0043 §3): the resident alias of the `on` primitive —
        // one registration channel, the decorator sugar lowers to it. Bound
        // BEFORE the source runs so the body's load-phase calls resolve;
        // the phase gate lives in the shared collector (sealed after
        // bind_event_handlers, error value after).
        engine.register_fn("ctx.on", collect_on);
        Ok(Self { engine })
    }
}

impl super::executor::Executor for SteelExecutor {
    fn load(&mut self, source: &str) -> anyhow::Result<()> {
        self.engine
            .run(source.to_owned())
            .map_err(|e| anyhow::anyhow!("steel load: {e:?}"))?;
        bind_event_handlers(&mut self.engine);
        Ok(())
    }

    fn call(&mut self, handler: &str, args: &Value) -> anyhow::Result<Value> {
        // Handlers are addressed by their EVENT name (the @on collector
        // binds functions under it). No fallback: a name that does not
        // resolve is an error, never a magic-entry redirect.
        let args_val =
            json_to_steel(args).map_err(|e| anyhow::anyhow!("steel args marshal: {e}"))?;
        let val = self
            .engine
            .call_function_by_name_with_args(handler, vec![args_val])
            .map_err(|e| anyhow::anyhow!("steel call {handler}: {e:?}"))?;
        steel_to_json(&val)
    }

    /// ADR-0034 envelope mode: steel's generator shape is call/cc-based
    /// and not reliably host-drivable across separate engine calls, so
    /// the handler is a repeatedly callable function that returns the
    /// `{item, done}` envelope explicitly (the framework injects
    /// `{stream_id, op}` into args and validates the envelope).
    fn iterate(&mut self, op: super::executor::StreamOp) -> anyhow::Result<Value> {
        super::executor::envelope_pull(self, &op)
    }

    fn as_any(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

/// Expose each host function as a steel builtin named `ctx.<bridge key>`
/// taking one JSON-string arg and returning a native steel value —
/// scripts get hashes/numbers/bools, not JSON strings to re-parse.
/// ADR-0043: one `ctx` object surface. Steel has no member access, but
/// the reader resolves full dotted symbol strings (`ctx.store` is one
/// name), so the object form is literal: a script writes `(ctx.store …)`,
/// `(ctx.iterate.start …)`, `(ctx.timer.register …)`.
fn register_host(engine: &mut Engine, host: Option<&HostBridge>) {
    let Some(bridge) = host else { return };
    for (name, f) in &bridge.functions {
        let f = f.clone();
        // Steel's register_fn requires 'static — leak the name (small,
        // bounded by the declared host functions) and clone the HostFn Arc.
        let name: &'static str = Box::leak(format!("ctx.{name}").into_boxed_str());
        engine.register_fn(name, move |arg: SteelVal| -> Result<SteelVal, String> {
            // Arg marshal: a steel string is tried as JSON first (object
            // form `{"field": ...}`) and falls back to a bare string value
            // (the bare-field-name form `"count"`). Other steel values
            // marshal through steel_to_json.
            let decoded: Value = match &arg {
                SteelVal::StringV(s) => {
                    let raw = s.to_string();
                    serde_json::from_str(&raw).unwrap_or(Value::String(raw))
                }
                other => steel_to_json(other).map_err(|e| e.to_string())?,
            };
            let out = (f)(decoded).map_err(|e| e.to_string())?;
            json_to_steel(&out)
        });
    }
}

/// Marshal a JSON value into native steel (hashes stay hashes).
fn json_to_steel(v: &Value) -> Result<SteelVal, String> {
    Ok(match v {
        Value::Null => SteelVal::Void,
        Value::Bool(b) => SteelVal::BoolV(*b),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                SteelVal::IntV(i as isize)
            } else {
                SteelVal::NumV(n.as_f64().unwrap_or(0.0))
            }
        }
        Value::String(s) => SteelVal::StringV(s.clone().into()),
        Value::Array(items) => SteelVal::ListV(
            items
                .iter()
                .map(json_to_steel)
                .collect::<Result<Vec<_>, String>>()?
                .into(),
        ),
        Value::Object(map) => {
            let mut hm = im_rc::HashMap::new();
            for (k, val) in map {
                hm.insert(SteelVal::StringV(k.clone().into()), json_to_steel(val)?);
            }
            SteelVal::HashMapV(steel::rvals::SteelHashMap::from(steel::gc::Gc::new(hm)))
        }
    })
}

fn steel_to_json(v: &SteelVal) -> ExecResult {
    let out = match v {
        SteelVal::Void => Value::Null,
        SteelVal::BoolV(b) => Value::Bool(*b),
        SteelVal::NumV(n) => serde_json::Number::from_f64(*n)
            .map(Value::Number)
            .unwrap_or(Value::Null),
        SteelVal::IntV(i) => Value::Number(((*i) as i64).into()),
        SteelVal::StringV(s) => Value::String(s.to_string()),
        SteelVal::ListV(l) => Value::Array(
            l.iter()
                .map(steel_to_json)
                .collect::<anyhow::Result<Vec<_>>>()?,
        ),
        SteelVal::VectorV(v) => Value::Array(
            v.iter()
                .map(steel_to_json)
                .collect::<anyhow::Result<Vec<_>>>()?,
        ),
        SteelVal::HashMapV(m) => {
            let mut map = serde_json::Map::new();
            for (k, val) in m.iter() {
                let key = steel_to_json(k)?;
                let Value::String(key) = key else {
                    anyhow::bail!("steel map key is not a string: {key}");
                };
                map.insert(key, steel_to_json(val)?);
            }
            Value::Object(map)
        }
        other => anyhow::bail!("unsupported steel return type: {other:?}"),
    };
    Ok(out)
}

/// One `on` declaration, collected during the load phase: the event, how its targets are keyed,
/// whether it is served only to bound users, and the handler bound under the event name.
#[derive(Clone)]
struct OnDecl {
    event: String,
    key: String,
    auth: bool,
    /// ADR-0058 §1: the delivery is not kept (no row, no cursor, no replay).
    transient: bool,
    handler: SteelVal,
}

thread_local! {
    /// (event, key, auth, handler) declarations collected by `on` during the
    /// body run. Thread-local because SteelVal carries Rc internals (not
    /// Send) and register_fn closures must be Send — the whole execution
    /// (VM + builtins) stays on one thread, so thread-local is exact.
    static DECLARATIONS: std::cell::RefCell<Vec<OnDecl>> =
        const { std::cell::RefCell::new(Vec::new()) };
    /// Reserved-name lifecycle hooks collected via `ctx.on` / `on` at load
    /// (names only — the handler binding rides DECLARATIONS' machinery is
    /// WRONG for hooks: they are NOT receives; this is the separate hook
    /// table the schema's `hooks` array carries, ADR-0043 §3).
    static HOOKS: std::cell::RefCell<Vec<String>> =
        const { std::cell::RefCell::new(Vec::new()) };
    /// The activation phase gate (ADR-0043 §3): set once the source has
    /// run and handlers are bound. After it, `ctx.on` / `on` are error
    /// values (dynamic subscription stays rejected — re-expressed as a
    /// phase gate, not a no-op).
    static SEALED: std::cell::RefCell<bool> = const { std::cell::RefCell::new(false) };
}

/// Reserved names (ADR-0043 §3) — the only names `ctx.on` accepts; they land in the
/// schema's `hooks` array, never in `receives`. Re-exported from induction's protocol
/// crate, because four spellings of one array is how carriers disagree.
pub use induction_protocol::schema::RESERVED_HOOKS;

/// Event-declaration collector, bound before the source runs: `(on "event" (hash "key" "field")
/// "key" handler)` records the declaration and returns the handler
/// unchanged. This IS `ctx.on`'s resident-side body (decorators are sugar
/// lowering to the same primitive, ADR-0043 §3): the load-phase registration
/// channel. A call after SEALED is an error value — the phase gate, never a
/// silent no-op. A `__`-prefixed event is a reserved lifecycle hook: it
/// lands in the HOOKS table (not receives) and takes no key.
fn register_on_collector(engine: &mut Engine) {
    DECLARATIONS.with(|d| d.borrow_mut().clear());
    HOOKS.with(|h| h.borrow_mut().clear());
    SEALED.with(|s| *s.borrow_mut() = false);
    engine.register_fn("on", collect_on);
}

/// THE ONE REGISTRATION CHANNEL: `on` (the decorator sugar) and `ctx.on` (its resident alias) both
/// land here, so the phase gate, the reserved-name rules and the declaration shape cannot drift
/// between two names for the same act.
///
/// `(on "ui:add-to-cart" (hash "key" "user_id" "auth" #t) handler)`: the event's knobs ride ONE
/// options hash rather than a positional key, because steel has no keyword arguments and a growing
/// tail of booleans is a shape nobody can read. The event is named once, here.
fn collect_on(event: String, opts: SteelVal, handler: SteelVal) -> Result<SteelVal, String> {
    if SEALED.with(|s| *s.borrow()) {
        return Err("ctx.on is legal during activation only (ADR-0043 §3 phase gate) — a handler-phase registration is an error, not a no-op".to_string());
    }
    if event.starts_with("__") {
        if !RESERVED_HOOKS.contains(&event.as_str()) {
            return Err(format!(
                "`{event}` is not a reserved hook name (allowed: {RESERVED_HOOKS:?})"
            ));
        }
        HOOKS.with(|h| {
            if !h.borrow().contains(&event) {
                h.borrow_mut().push(event);
            }
        });
        return Ok(handler);
    }
    let (key, auth, transient) = on_opts(&opts)?;
    DECLARATIONS.with(|d| {
        d.borrow_mut().push(OnDecl {
            event,
            key,
            auth,
            transient,
            handler: handler.clone(),
        })
    });
    Ok(handler)
}

/// Read a declaration's options hash: `key` (the payload field carrying the instance) and `auth`
/// (serve this event only to senders with a bound user). Absent = the empty string / false, so
/// `(hash)` declares a keyless public subscription.
fn on_opts(opts: &SteelVal) -> Result<(String, bool, bool), String> {
    let SteelVal::HashMapV(map) = opts else {
        return Err(
            "on: the second argument is the declaration's options hash — (on \"ui:x\" (hash \"key\" \"user_id\" \"auth\" #t) handler)"
                .to_string(),
        );
    };
    let get = |name: &str| map.get(&SteelVal::StringV(name.into()));
    let key = match get("key") {
        Some(SteelVal::StringV(s)) => s.to_string(),
        Some(other) => return Err(format!("on: `key` must be a string, got {other:?}")),
        None => String::new(),
    };
    let auth = match get("auth") {
        Some(SteelVal::BoolV(b)) => *b,
        Some(other) => return Err(format!("on: `auth` must be a boolean, got {other:?}")),
        None => false,
    };
    let transient = match get("transient") {
        Some(SteelVal::BoolV(b)) => *b,
        Some(other) => return Err(format!("on: `transient` must be a boolean, got {other:?}")),
        None => false,
    };
    Ok((key, auth, transient))
}

/// Seal the activation phase: after this, `on`/`ctx.on` are error values.
/// Called once the source has run and handlers are bound.
fn seal_activation() {
    SEALED.with(|s| *s.borrow_mut() = true);
}

/// The collected reserved-hook names (schema `hooks` array).
fn collected_hooks() -> Vec<String> {
    HOOKS.with(|h| h.borrow().clone())
}

/// Bind collected handlers under their event names (register_value —
/// dotted names are fine: env lookup is by string, not parser ident).
fn bind_event_handlers(engine: &mut Engine) {
    DECLARATIONS.with(|d| {
        for decl in d.borrow().iter() {
            engine.register_value(&decl.event, decl.handler.clone());
        }
    });
    // Reserved hooks bind under their own names (the realm calls them by
    // the reserved name through the executor, ADR-0043 §3).
    DECLARATIONS.with(|d| {
        for decl in d.borrow().iter() {
            if decl.event.starts_with("__") {
                engine.register_value(&decl.event, decl.handler.clone());
            }
        }
    });
    seal_activation();
}

/// Ctx-fn stubs for the introspection throwaway engine ONLY (never the
/// resident executor — there the real host bridge functions must win).
/// The list mirrors aura's ctx bridge (`crates/realm/src/ctx.rs`
/// host_bridge_for) EXACTLY under the ADR-0043 dotted method paths
/// (timer/queue landed 2026-10-09, ADR-0016 §3b; ctx_timer_* renamed with
/// the ctx object):
/// scripts reference `ctx.*` host fns at load time (steel resolves free
/// identifiers when the define is compiled), but the host bridge is not
/// available during introspection. The stubs exist so the script loads;
/// they error if ever invoked (introspection never calls a handler).
fn register_ctx_stubs(engine: &mut Engine) {
    const CTX_STUBS: &[&str] = &[
        "ctx.invoke",
        "ctx.store",
        // Durable data by name (ADR-0003 §7): the script asks, the node transfers, and the answer is
        // a locator. The stub exists so a source that uses it LOADS during introspection.
        "ctx.resource",
        "ctx.schema",
        "ctx.emit",
        // aura ADR-0056: the verb that hands a job to the realm. The stub keeps a
        // source that dispatches loadable at introspection, exactly like the rest.
        "ctx.dispatch",
        "ctx.queue.depth",
        "ctx.queue.skip_to_head",
        "ctx.timer.register",
        "ctx.timer.cancel",
        "ctx.iterate.start",
        "ctx.iterate.next",
        "ctx.iterate.dispose",
        // Stage one of a stop (aura ADR-0047): a script asks at a boundary it
        // already has, so the stub has to exist for the source to load.
        "ctx.stop.poll",
        "ctx.stop.clear",
    ];
    for name in CTX_STUBS {
        let name: &'static str = Box::leak((*name).to_string().into_boxed_str());
        engine.register_fn(name, move |_arg: SteelVal| -> Result<SteelVal, String> {
            Err("ctx function called during introspection (no host bridge)".to_string())
        });
    }
    // ctx.on is NOT a stub: at introspection the source runs for real (the
    // collector must see its registrations), so the introspection engine
    // binds the same primitive the resident executor binds (register_on_collector
    // owns the gate + the reserved-name rules, ADR-0043 §3).
    engine.register_fn("ctx.on", collect_on);
    // The okm storage surface (collection fns + codec fns) follows the
    // SAME define-compile trap: a handler referencing `(collection-merge!
    // ...)` or `(okm-encode-key! ...)` needs the names to exist at
    // load, or the declaration is dropped silently. The stub arms
    // error if called (introspection never calls a handler). Resident
    // executors get the REAL fns (SteelExecutor::new / okm_steel::register
    // — never shadowed here, the same scoping rule as the ctx stubs).
    okm_steel::collection::StorageRegistry::register_stubs(engine);
    okm_steel::collection::register_codec_stubs(engine);
}

fn collected() -> Vec<OnDecl> {
    DECLARATIONS.with(|d| d.borrow().clone())
}

/// Upload-time introspection: run the source once in a fresh VM (load
/// discarded after) with the `on` collector bound, call the script's
/// `interface_schema` if it wrote one, and merge field-wise with the
/// collector-derived half. One name, one call — uniform with python.
pub fn introspect(source: &str) -> ExecResult {
    let mut engine = Engine::new();
    register_on_collector(&mut engine);
    register_ctx_stubs(&mut engine);
    engine
        .run(source.to_owned())
        .map_err(|e| anyhow::anyhow!("steel load: {e:?}"))?;
    seal_activation();
    let declarations = collected();

    // Derived half from the collected declarations.
    let mut receives = serde_json::Map::new();
    let mut wildcards: Vec<Value> = Vec::new();
    for decl in declarations.iter() {
        // A pattern is a PREFIX plus `*`, whatever namespace it lives in: `order.*` was the
        // only spelling the split recognised, so `ui:*` — the aura namespaces prism speaks —
        // fell through to `receives` as a literal event name that could never match.
        if decl.event.ends_with('*') {
            // ONE shape for a wildcard entry, and its knobs travel with it: `(on "ui:*" (hash
            // "auth" #t) h)` must not lose the gate on the way to the schema, which is exactly
            // what a bare pattern string did — the declaration said `auth`, the schema said
            // nothing, and a script could not reach a gated wildcard at all.
            let mut entry = serde_json::Map::new();
            entry.insert("pattern".into(), Value::String(decl.event.clone()));
            if decl.auth {
                entry.insert("auth".into(), Value::Bool(true));
            }
            if decl.transient {
                // ADR-0058 §1: the keeping travels with the declaration, like the gate.
                entry.insert("transient".into(), Value::Bool(true));
            }
            wildcards.push(Value::Object(entry));
            continue;
        }
        let mut entry = serde_json::Map::new();
        if !decl.key.is_empty() {
            entry.insert("key".into(), Value::String(decl.key.clone()));
        }
        // The declaration's own words in its own entry (python's `@on(..., auth=True)` lands in
        // the same place): one entry per event, so the event name is written once.
        if decl.auth {
            entry.insert("auth".into(), Value::Bool(true));
        }
        if decl.transient {
            entry.insert("transient".into(), Value::Bool(true));
        }
        receives.insert(decl.event.clone(), Value::Object(entry));
    }
    let mut derived = Value::Object(
        [
            ("receives".to_string(), Value::Object(receives)),
            ("wildcard_receives".to_string(), Value::Array(wildcards)),
        ]
        .into_iter()
        .collect(),
    );
    // Reserved hooks (ADR-0043 §3): the collected `__` names ride the
    // schema as data — engine.register seeds BoothType.hook_declared
    // from this array.
    let hooks = collected_hooks();
    if !hooks.is_empty() {
        if let Value::Object(map) = &mut derived {
            map.insert(
                "hooks".into(),
                Value::Array(hooks.into_iter().map(Value::String).collect()),
            );
        }
    }

    // Explicit half: the script's own interface_schema, if it wrote one.
    // A missing fn = no explicit half; a fn that RAN and failed = the error
    // surfaces (a gate violation inside the schema call is a declaration
    // error, not a silent absence — the phase gate must stay observable).
    // Value presence, not shape: a missing fn = no explicit half; a
    // defined-but-not-function binding fails the call below and SURFACES
    // (declaration error, not a silent absence). Same discipline as the
    // phase gate: failures inside the schema call stay observable.
    let has_explicit = engine.extract_value("interface_schema").is_ok();
    let explicit: Option<Value> = if has_explicit {
        Some(steel_to_json(
            &engine
                .call_function_by_name_with_args(
                    "interface_schema",
                    vec![SteelVal::StringV("{}".into())],
                )
                .map_err(|e| anyhow::anyhow!("interface_schema: {e:?}"))?,
        )?)
    } else {
        None
    };

    Ok(match explicit {
        Some(e) => merge_schema(derived, e),
        None => derived,
    })
}

/// Field-wise merge: the derived (collector) half wins on its keys;
/// the explicit half contributes everything else (lifecycle, ...).
/// `receives` is deep-merged key-by-key — a top-level `or_insert` would
/// let the collector's (empty) map shadow an explicit hand-written
/// receives block, silently dropping it (python's module-side merge
/// composes both sources into one map; steel merges here).
fn merge_schema(derived: Value, explicit: Value) -> Value {
    fn deep_merge_receives(
        d: &mut serde_json::Map<String, Value>,
        e: &serde_json::Map<String, Value>,
    ) {
        for k in ["receives", "wildcard_receives"] {
            match (d.get_mut(k), e.get(k)) {
                // receives: a map — explicit entries contribute keys the
                // collector did not declare (collision: collector wins).
                (Some(Value::Object(dm)), Some(Value::Object(em))) => {
                    for (ek, ev) in em {
                        dm.entry(ek.clone()).or_insert_with(|| ev.clone());
                    }
                }
                // wildcard_receives: an array of patterns — set union.
                (Some(Value::Array(da)), Some(Value::Array(ea))) => {
                    for pat in ea {
                        if !da.contains(pat) {
                            da.push(pat.clone());
                        }
                    }
                }
                // Derived side missing or differently shaped: take explicit.
                (None | Some(Value::Null), Some(v)) => {
                    d.insert(k.to_string(), v.clone());
                }
                _ => {}
            }
        }
    }
    match (derived, explicit) {
        (Value::Object(mut d), Value::Object(e)) => {
            for (k, v) in &e {
                if k == "receives" || k == "wildcard_receives" {
                    continue; // deep-merged below
                }
                d.entry(k.clone()).or_insert_with(|| v.clone());
            }
            deep_merge_receives(&mut d, &e);
            Value::Object(d)
        }
        (d, _) => d,
    }
}
