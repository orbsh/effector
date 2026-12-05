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

use base64::engine::general_purpose::STANDARD;
use base64::Engine;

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
    ) -> Result<score_core::methods::Answer, String> {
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
        // A host function that cannot answer yet says so: `{"$park": {"key": …}}` is
        // the one shape this bridge reads as a wait instead of a value, and the key
        // is the host's own name for it (score ADR-0016 §2 — the token is the
        // engine's). Everything else is a value: "one call, one value" is the rest
        // of the contract, and a host that needs a person is exactly the case where
        // it cannot hold.
        if let Some(park) = answer.get("$park") {
            let key = park
                .get("key")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            return Ok(score_core::methods::Answer::Pending { key });
        }
        let value = score_core::value::from_json(&answer.to_string())
            .map_err(|e| format!("`{name}` answered with a value score cannot hold: {e}"))?;
        Ok(score_core::methods::Answer::Value(value))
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
    /// Runs that handed values out mid-flight, waiting to be pulled. A graph
    /// finishes in one firing pass, so the items are already in hand: the map
    /// holds what is left of them, not a suspended computation.
    streams: BTreeMap<String, Stream>,
}

/// What a started stream still owes: the yields it has not handed over, and the
/// answer that ends it.
struct Stream {
    items: std::vec::IntoIter<Value>,
    answer: Value,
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
            streams: BTreeMap::new(),
        })
    }

    /// A graph has one answer and may hand out values on the way to it: `yield`
    /// is a tee (score ADR-0012 §1 / 0016), so a run that used it leaves both an
    /// answer and the values it let out, in the order they left.
    ///
    /// A run that PARKED is refused by its tokens rather than reported as a
    /// missing answer: this carrier keeps no journal between calls, so there is
    /// nowhere to put the answer a parked step is waiting for. Saying "the answer
    /// never fired" would blame the program for the host's shape.
    /// One call: a fresh run, or the continuation of one this carrier handed out
    /// parked.
    ///
    /// A park cannot be answered here — this executor keeps nothing between calls
    /// (ADR-0007: a call is a value) — so the run LEAVES as a journal: one
    /// `From(snapshot)` record, which is score's own portable form for exactly this
    /// (`score compact` writes the same shape). The value says which tokens are
    /// waiting, and the caller's next call carries the journal back with the
    /// answers:
    ///
    /// ```text
    /// {"parked": {"tokens": [1], "journal": "<base64>"}}
    /// {"resume": {"journal": "<base64>", "answers": {"1": 42}}}
    /// ```
    ///
    /// Nothing of the run survives in this process, which is the point: the
    /// journal can wait in a durable place for as long as the person does.
    fn run(&self, handler: &str, args: &Value) -> anyhow::Result<(Value, Vec<Value>)> {
        let mut given: BTreeMap<String, score_core::Value> = BTreeMap::new();
        let mut resume: Option<(Vec<u8>, BTreeMap<u64, score_core::Value>)> = None;
        match args {
            Value::Null => {}
            Value::Object(map) => {
                for (k, v) in map {
                    if k == "resume" {
                        resume = Some(read_resume(v)?);
                        continue;
                    }
                    let value = score_core::value::from_json(&v.to_string())
                        .map_err(|e| anyhow::anyhow!("score args `{k}`: {e}"))?;
                    given.insert(k.clone(), value);
                }
            }
            other => anyhow::bail!("score args must be an object, got {other}"),
        }
        let mut inst = match resume {
            Some((journal, answers)) => self.continued(&journal, &answers, &given)?,
            None => {
                let seed = score_core::exec::input_seed(&self.graph, &given)
                    .map_err(|e| anyhow::anyhow!("score args: {e}"))?;
                score_core::exec::Instance::new(
                    std::sync::Arc::new(self.graph.clone()),
                    &seed,
                    std::sync::Arc::new(self.methods.clone()),
                    0,
                )
                .map_err(|e| anyhow::anyhow!("{e}"))?
            }
        };
        // Claimed one phase at a time rather than through `Instance::run`: the
        // difference between a finished run and one whose steps are waiting is
        // what `claim` answers (score ADR-0016 §5), and it is the difference this
        // carrier has to make as a value instead of as an error.
        loop {
            let Some(phase) = inst
                .claim(&mut |_| {})
                .map_err(|e| anyhow::anyhow!("{e}"))?
            else {
                break;
            };
            inst.submit(phase, false, &mut |_| {})
                .map_err(|e| anyhow::anyhow!("{e}"))?;
        }
        let waiting = inst.suspended();
        if !waiting.is_empty() {
            let snap = inst.snapshot().map_err(|e| anyhow::anyhow!("{e}"))?;
            let journal = score_core::journal::write_with(
                self.graph.fingerprint(),
                &given,
                &[score_core::journal::Record::From(snap)],
            );
            let tokens: Vec<u64> = waiting.iter().map(|w| w.token).collect();
            return Ok((
                serde_json::json!({
                    "parked": { "tokens": tokens, "journal": STANDARD.encode(&journal) }
                }),
                Vec::new(),
            ));
        }
        self.finish(inst, handler)
    }

    /// A journal this carrier handed out, plus the answers that came back: the
    /// answers go on as records (an answer IS a firing, score ADR-0016 §2), the
    /// whole list replays into an instance, and the caller drives it from there.
    /// The journal's header must name this graph: a state from another program is
    /// not a state of this one.
    fn continued(
        &self,
        journal: &[u8],
        answers: &BTreeMap<u64, score_core::Value>,
        given: &BTreeMap<String, score_core::Value>,
    ) -> anyhow::Result<score_core::exec::Instance> {
        let read = score_core::journal::read(journal)
            .map_err(|e| anyhow::anyhow!("resume: {e}"))?;
        read.check(self.graph.fingerprint())
            .map_err(|e| anyhow::anyhow!("resume: {e}"))?;
        let mut records = read.records.clone();
        let mut seq = records.iter().map(score_core::journal::Record::seq).max().unwrap_or(0);
        for (token, value) in answers {
            seq += 1;
            records.push(score_core::journal::Record::Answer(
                score_core::journal::Answer {
                    seq,
                    token: *token,
                    value: value.clone(),
                },
            ));
        }
        let inputs = score_core::exec::input_seed(&self.graph, given)
            .map_err(|e| anyhow::anyhow!("score args: {e}"))?;
        score_core::exec::resume_instance(&self.graph, &records, &inputs, seq, &self.methods)
            .map_err(|e| anyhow::anyhow!("resume: {e}"))
    }

    /// A run with nothing left to do: what it answered, and what it handed out on
    /// the way (`yield` is a tee, score ADR-0012 §1).
    fn finish(
        &self,
        inst: score_core::exec::Instance,
        handler: &str,
    ) -> anyhow::Result<(Value, Vec<Value>)> {
        let run = inst.run(false, None).map_err(|e| anyhow::anyhow!("{e}"))?;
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
        let answer: Value = serde_json::from_str(&value.to_json())
            .map_err(|e| anyhow::anyhow!("score answer `{answer}` does not cross as JSON: {e}"))?;
        let mut yields = Vec::with_capacity(run.yields.len());
        for y in &run.yields {
            yields.push(serde_json::from_str(&y.value.to_json()).map_err(|e| {
                anyhow::anyhow!("score yield does not cross as JSON: {e}")
            })?);
        }
        Ok((answer, yields))
    }
}

/// The two things a `resume` says: the journal (base64, because it is bytes and
/// the wire is JSON) and the answers by token.
fn read_resume(value: &Value) -> anyhow::Result<(Vec<u8>, BTreeMap<u64, score_core::Value>)> {
    let journal = value
        .get("journal")
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow::anyhow!("`resume` wants the `journal` the parked value handed out"))?;
    let bytes = STANDARD
        .decode(journal.as_bytes())
        .map_err(|e| anyhow::anyhow!("`resume.journal` is not base64: {e}"))?;
    let mut answers = BTreeMap::new();
    if let Some(map) = value.get("answers").and_then(Value::as_object) {
        for (token, raw) in map {
            let token: u64 = token
                .parse()
                .map_err(|_| anyhow::anyhow!("`answers` is keyed by token, not `{token}`"))?;
            let value = score_core::value::from_json(&raw.to_string())
                .map_err(|e| anyhow::anyhow!("answer `{token}`: {e}"))?;
            answers.insert(token, value);
        }
    }
    Ok((bytes, answers))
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
        let (answer, _) = self.run(handler, args)?;
        Ok(answer)
    }

    /// The unified seam (ADR-0036): a graph that yielded answers as a stream —
    /// one item per `yield`, in the order they left — and ends with the answer
    /// the run settled on. A graph that yielded nothing answers once, in its
    /// Start, as `{done: true, value}`: that is what every non-generator carrier
    /// answers, and refusing the verb would make a score booth unreachable.
    ///
    /// `Dispose` succeeds whether or not the stream was drained: abandoning a
    /// stream is not a failure, and this one holds nothing outside itself.
    fn iterate(&mut self, op: StreamOp) -> ExecResult {
        match op {
            StreamOp::Start {
                stream_id,
                handler,
                args,
            } => {
                if self.streams.contains_key(&stream_id) {
                    anyhow::bail!("score iterate: stream id '{stream_id}' already live");
                }
                let (answer, yields) = self.run(&handler, &args)?;
                let mut items = yields.into_iter();
                match items.next() {
                    None => Ok(serde_json::json!({ "done": true, "value": answer })),
                    Some(first) => {
                        self.streams.insert(stream_id, Stream { items, answer });
                        Ok(serde_json::json!({ "done": false, "item": first }))
                    }
                }
            }
            StreamOp::Next { stream_id, .. } => {
                let Some(mut stream) = self.streams.remove(&stream_id) else {
                    anyhow::bail!(
                        "score has no stream to pull: the graph answered once, in its Start"
                    );
                };
                match stream.items.next() {
                    None => Ok(serde_json::json!({ "done": true, "value": stream.answer })),
                    Some(item) => {
                        self.streams.insert(stream_id, stream);
                        Ok(serde_json::json!({ "done": false, "item": item }))
                    }
                }
            }
            StreamOp::Dispose { stream_id, .. } => {
                self.streams.remove(&stream_id);
                Ok(serde_json::json!({ "done": true }))
            }
        }
    }

    fn as_any(&mut self) -> &mut dyn std::any::Any {
        self
    }
}