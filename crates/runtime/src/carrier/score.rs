//! score carrier (ADR-0007): a graph as an operation body.
//!
//! score names steps it does not implement and asks a stack of method tables;
//! here the topmost layer is the host bridge, so a step the language does not
//! own becomes one `ctx.<name>` call and its answer goes on as a value. The
//! carrier interprets no name: it looks the string up in the bridge, hands the
//! ports across as one object (every `ctx` function takes one), and believes the
//! result. Nothing here knows which names are tools, which are context, or what
//! any of them mean.

use std::collections::BTreeMap;

use serde_json::Value;

use super::executor::StreamOp;
use super::{ExecResult, HostBridge};

/// The bridge as a method table: one interface per registered function — the
/// names are known, the shapes are not (the host's functions take one object and
/// say nothing about it), so a node's ports are the ones it names.
///
/// A `*` interface sits last in the same layer, so a name nobody registered is
/// answered by the bridge's own sentence rather than by score's "no method": the
/// reader is looking at a host that did not supply the name, and that is what
/// the error should say.
struct Bridge {
    functions: BTreeMap<String, super::HostFn>,
}

impl score_core::MethodTable for Bridge {
    fn signatures(&self) -> Vec<score_core::Interface> {
        let mut out: Vec<score_core::Interface> = self
            .functions
            .keys()
            .map(|name| score_core::Interface::new(name, Vec::new(), score_core::Ty::Dyn))
            .collect();
        out.push(score_core::Interface::new("*", Vec::new(), score_core::Ty::Dyn));
        out
    }

    fn invoke(
        &self,
        name: &str,
        ports: &BTreeMap<&str, score_core::Value>,
    ) -> Result<score_core::Value, String> {
        let f = self
            .functions
            .get(name)
            .ok_or_else(|| format!("nothing is bound under `{name}`"))?;
        // One argument, as every ctx function takes: the node's ports as an
        // object. A program that writes `x = ctx.invoke(type: "booth", key: "k")`
        // therefore hands over exactly `{"type": "booth", "key": "k"}`.
        let mut arg = serde_json::Map::new();
        for (port, value) in ports {
            let json: Value = serde_json::from_str(&value.to_json())
                .map_err(|e| format!("`{name}` port `{port}` does not cross as JSON: {e}"))?;
            arg.insert((*port).to_string(), json);
        }
        let answer = f(Value::Object(arg)).map_err(|e| format!("`{name}`: {e}"))?;
        score_core::value::from_json(&answer.to_string())
            .map_err(|e| format!("`{name}` answered with a value score cannot hold: {e}"))
    }
}

/// A loaded score program and the table it was checked against.
///
/// `load` runs once (parse, then validate against the table); `call` runs the
/// graph and returns the answer node's value. There is no state between calls
/// beyond the parsed graph — a run is a value, and its journal is gone with the
/// call.
pub struct ScoreExecutor {
    graph: score_core::Graph,
    methods: score_core::Methods,
}

// The same assertion the steel carrier makes, and for the same reason: score's
// table is a stack of `dyn MethodTable`, so the type is Send-free at the type
// level even though every layer this carrier registers (the bridge over `Arc`
// host functions, and `std`) is Send. A host that hands in a layer holding an
// `Rc` would make this a lie — it also could not be called from another thread
// at all, so the assumption is the carrier's contract, not a runtime risk.
unsafe impl Send for ScoreExecutor {}

impl ScoreExecutor {
    pub fn new(host: Option<&HostBridge>) -> anyhow::Result<Self> {
        let mut methods = score_core::Methods::std();
        if let Some(bridge) = host {
            methods = methods.layer(Bridge {
                functions: bridge.functions.clone(),
            });
        }
        Ok(Self {
            graph: empty_graph(),
            methods,
        })
    }
}

/// A graph with nothing in it: `load` replaces it before anything runs, and a
/// call before a load is "the answer node never fired" rather than a panic.
fn empty_graph() -> score_core::Graph {
    score_core::Graph {
        nodes: Vec::new(),
        edges: Vec::new(),
        ..Default::default()
    }
}

impl super::executor::Executor for ScoreExecutor {
    fn load(&mut self, source: &str) -> anyhow::Result<()> {
        let mut graph = score_lang::parse(source).map_err(|e| anyhow::anyhow!("score load: {e}"))?;
        // The table is the realm's, so this is the check that can be made here:
        // every step is typed by the interface of the layer that will answer it.
        // Existence is not asked (score ADR-0001 §3) — a name the table has not
        // got fails at the firing, naming the node. The check takes the graph by
        // `&mut` because the front end settles its own bookkeeping in place.
        score_core::validate_with(&mut graph, &self.methods)
            .map_err(|e| anyhow::anyhow!("score load: {e}"))?;
        self.graph = graph;
        Ok(())
    }

    fn call(&mut self, handler: &str, args: &Value) -> ExecResult {
        // Missing input is a refusal in score itself (`input_seed` names the
        // declared entries), so the carrier does not invent defaults.
        let mut given: BTreeMap<String, score_core::Value> = BTreeMap::new();
        match args {
            Value::Null => {}
            Value::Object(map) => {
                for (k, v) in map {
                    let value = score_core::value::from_json(&v.to_string())
                        .map_err(|e| anyhow::anyhow!("score args `{k}`: {e}"))?;
                    given.insert(k.clone(), value);
                }
            }
            other => anyhow::bail!("score args must be an object, got {other}"),
        }
        let seed = score_core::exec::input_seed(&self.graph, &given)
            .map_err(|e| anyhow::anyhow!("score args: {e}"))?;
        let run = score_core::exec::run_from_methods(&self.graph, false, &seed, 0, &self.methods)
            .map_err(|e| anyhow::anyhow!("{e}"))?;

        let answer = if handler.is_empty() { "out" } else { handler };
        let value = run
            .values
            .iter()
            .find(|((node, _), _)| node == answer)
            .map(|(_, value)| value);
        // A node that never fired is not `null`: it means the program took a path
        // that does not produce the answer, and the caller needs to hear that.
        let Some(value) = value else {
            anyhow::bail!("the graph's answer `{answer}` never fired");
        };
        serde_json::from_str(&value.to_json())
            .map_err(|e| anyhow::anyhow!("score answer `{answer}` does not cross as JSON: {e}"))
    }

    /// A graph has one value, and the unified seam still has to be answered
    /// (ADR-0036): a plain Start crosses as a stream of length one —
    /// `{done: true, value}` — which is what every non-generator carrier
    /// answers. Refusing the verb instead would make a score booth unreachable
    /// from the host that only speaks it.
    ///
    /// `Next` refuses because there is nothing to pull: one value, delivered
    /// once. `Dispose` succeeds because there is nothing to abandon — and a
    /// teardown that returned an error would report a failure that did not
    /// happen.
    fn iterate(&mut self, op: StreamOp) -> ExecResult {
        match op {
            StreamOp::Start { handler, args, .. } => {
                let value = self.call(&handler, &args)?;
                Ok(serde_json::json!({ "done": true, "value": value }))
            }
            StreamOp::Next { .. } => anyhow::bail!(
                "score has no stream to pull: the graph answered once, in its Start"
            ),
            StreamOp::Dispose { .. } => Ok(serde_json::json!({ "done": true })),
        }
    }

    fn as_any(&mut self) -> &mut dyn std::any::Any {
        self
    }
}