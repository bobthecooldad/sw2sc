//! [`Evaluator`] over `solidcraft-cli`, for running the converter natively (tests, comparing
//! with the Python). The plugin uses the host's `evaluate` interface instead.

use std::collections::HashSet;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Output, Stdio};
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::verify::{eval_from, Eval, Evaluator};

pub struct CliEvaluator {
    pub cli: PathBuf,
    dir: PathBuf,
    start: Instant,
    n: u64,
    session: Option<Session>,
    /// How often a session failed; after a few, each design is opened whole as before.
    broken: usize,
    /// When to stop: SolidCraft still running then is ended, and nothing more is evaluated.
    pub deadline: Option<Instant>,
    /// Keep the tree as far as it builds where the rebuild fails (`Evaluator::keep_partial`).
    pub keep_partial: bool,
}

/// Fewer features than this open as fast whole as in a session.
const SESSION_FEATURES: usize = 3;
/// Features added to one session before it is started anew, to keep its memory in bounds.
const SESSION_ADDS: usize = 2000;
/// Sessions that may fail before none is started any more.
const SESSION_FAILURES: usize = 3;

/// One feature as a session adds it, with the parameters it is the first to use.
#[derive(PartialEq)]
struct Step {
    feature: Value,
    params: Vec<Value>,
}

/// A SolidCraft kept running with a design open. The search's designs mostly differ in their last
/// features only: those are taken back and the new ones added, so SolidCraft builds just them
/// instead of the whole tree.
struct Session {
    child: Child,
    stdin: ChildStdin,
    /// SolidCraft's replies, read on a thread of their own so that waiting can be given up.
    replies: Receiver<String>,
    deadline: Option<Instant>,
    id: u64,
    /// The design without its features, parameters and name (its units, its sheet rules …).
    head: Value,
    steps: Vec<Step>,
    adds: usize,
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn lines_of(mut from: BufReader<ChildStdout>) -> Receiver<String> {
    let (send, receive) = std::sync::mpsc::channel();
    std::thread::spawn(move || loop {
        let mut line = String::new();
        if from.read_line(&mut line).unwrap_or(0) == 0 || send.send(line).is_err() {
            break;
        }
    });
    receive
}

/// `Command::output`, ending the program at the deadline (None then).
fn output_by(command: &mut Command, deadline: Option<Instant>) -> Option<Output> {
    let Some(deadline) = deadline else { return command.output().ok() };
    if Instant::now() >= deadline {
        return None;
    }
    let mut child = command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().ok()?;
    // (both pipes drained meanwhile: a program with a full one never ends)
    fn drain(from: Option<impl std::io::Read + Send + 'static>) -> std::thread::JoinHandle<Vec<u8>> {
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            if let Some(mut f) = from {
                let _ = f.read_to_end(&mut bytes);
            }
            bytes
        })
    }
    let (out, err) = (drain(child.stdout.take()), drain(child.stderr.take()));
    let status = loop {
        if let Some(s) = child.try_wait().ok()? {
            break s;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        }
        std::thread::sleep(Duration::from_millis(15));
    };
    Some(Output { status, stdout: out.join().ok()?, stderr: err.join().ok()? })
}

impl Drop for CliEvaluator {
    fn drop(&mut self) {
        // (the session first: it has a file of the folder open)
        self.session = None;
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// The design without what a session adds step by step, or None for one with more in it than a
/// part has (an assembly's components and joints …), which is opened whole. A finished part has
/// its one component, placed once, and metadata, which changes no shape.
fn head_of(design: &Value) -> Option<Value> {
    let mut o = design.as_object()?.clone();
    if o.keys().any(|k| !["format", "name", "units", "params", "features", "next_id", "sheet", "metadata", "components", "occurrences"].contains(&k.as_str())) {
        return None;
    }
    if ["components", "occurrences"].iter().any(|k| o.get(*k).is_some_and(|v| v.as_array().is_none_or(|a| a.len() > 1))) {
        return None;
    }
    for k in ["name", "params", "features", "next_id", "metadata"] {
        o.remove(k);
    }
    Some(Value::Object(o))
}

/// The design's features with their parameters, each parameter with the first feature that names
/// it (or names one whose expression does).
fn steps_of(design: &Value) -> Option<Vec<Step>> {
    let no = vec![];
    let params = design["params"].as_array().unwrap_or(&no);
    let mut done: HashSet<usize> = HashSet::new();
    let mut out = Vec::new();
    for f in design["features"].as_array()? {
        let mut text = f.to_string();
        let mut mine: Vec<usize> = Vec::new();
        loop {
            let more: Vec<usize> = (0..params.len()).filter(|k| !done.contains(k) && params[*k]["name"].as_str().is_some_and(|n| text.contains(n))).collect();
            if more.is_empty() {
                break;
            }
            for k in more {
                done.insert(k);
                mine.push(k);
                text.push_str(params[k]["expr"].as_str().unwrap_or(""));
            }
        }
        mine.sort_unstable();
        let mut ps = Vec::new();
        for k in mine {
            let mut p = json!({"name": params[k]["name"], "expression": params[k]["expr"]});
            for key in ["unit", "comment"] {
                if params[k][key].is_string() {
                    p[key] = params[k][key].clone();
                }
            }
            ps.push(p);
        }
        out.push(Step { feature: f.clone(), params: ps });
    }
    Some(out)
}

impl Session {
    fn start(cli: &Path, dir: &Path, design: &Value, head: Value, deadline: Option<Instant>) -> Option<Self> {
        let mut base = design.clone();
        base["params"] = json!([]);
        base["features"] = json!([]);
        // (past the ids of a finished part's component and its placement)
        let ids = ["components", "occurrences"].iter().flat_map(|k| design[*k].as_array().into_iter().flatten()).filter_map(|x| x["id"].as_u64());
        base["next_id"] = json!(ids.max().unwrap_or(0) + 1);
        let p = dir.join("session.solidcraft");
        std::fs::write(&p, serde_json::to_vec(&base).ok()?).ok()?;
        let mut child = Command::new(cli)
            .args(["mcp", "--headless", "--structured", "--compact", "--in"])
            .arg(&p)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        let (stdin, stdout) = (child.stdin.take()?, BufReader::new(child.stdout.take()?));
        let mut s = Session { child, stdin, replies: lines_of(stdout), deadline, id: 0, head, steps: Vec::new(), adds: 0 };
        s.request("initialize", json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "client", "version": "1"}}))?;
        writeln!(s.stdin, "{}", json!({"jsonrpc": "2.0", "method": "notifications/initialized"})).ok()?;
        Some(s)
    }

    fn request(&mut self, method: &str, params: Value) -> Option<Value> {
        self.id += 1;
        writeln!(self.stdin, "{}", json!({"jsonrpc": "2.0", "id": self.id, "method": method, "params": params})).ok()?;
        self.stdin.flush().ok()?;
        loop {
            let line = match self.deadline {
                Some(d) => self.replies.recv_timeout(d.saturating_duration_since(Instant::now())).ok()?,
                None => self.replies.recv().ok()?,
            };
            let Ok(mut v) = serde_json::from_str::<Value>(&line) else { continue };
            if v["id"].as_u64() == Some(self.id) {
                return v.get_mut("result").map(Value::take);
            }
        }
    }

    /// A command's reply, or None when it is refused.
    fn run(&mut self, command: &str, params: Value) -> Option<Value> {
        let mut r = self.request("tools/call", json!({"name": "execute", "arguments": {"command": command, "params": params}}))?;
        if r["isError"] == json!(true) {
            return None;
        }
        r["structuredContent"].get_mut("result").map(Value::take)
    }

    /// The design with these steps, from the one open now; Some(false) where SolidCraft doesn't
    /// take a step as it is, and the design is to be opened whole.
    fn to(&mut self, steps: Vec<Step>) -> Option<bool> {
        let same = self.steps.iter().zip(&steps).take_while(|(a, b)| a == b).count();
        while self.steps.len() > same {
            self.run("edit.undo", json!({}))?;
            self.steps.pop();
        }
        for s in steps.into_iter().skip(same) {
            let r = self.request("tools/call", json!({"name": "execute", "arguments": {"command": "timeline.add", "params": {"feature": s.feature, "params": s.params}}}))?;
            if r["isError"] == json!(true) {
                return Some(false);
            }
            self.adds += 1;
            self.steps.push(s);
        }
        Some(true)
    }

    /// What `eval` says of the design open now: its bodies, their total and the timeline.
    fn measure(&mut self) -> Option<Value> {
        let doc = self.run("document.inspect", json!({"timeline": "summary", "bodies": false}))?;
        let timeline = doc["timeline"].as_array()?;
        if timeline.len() != self.steps.len() {
            return None;
        }
        let m = self.run("inspect.measure", json!({}))?;
        Some(json!({"bodies": m["bodies"], "total": m["total"], "timeline": timeline,
            "sketches": doc["sketches"], "params": doc["params"]}))
    }
}

impl CliEvaluator {
    pub fn new(cli: impl Into<PathBuf>) -> Self {
        // (one folder each: evaluators may run side by side)
        static MADE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let k = MADE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("sw2sc-rs-{}-{k}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        CliEvaluator { cli: cli.into(), dir, start: Instant::now(), n: 0, session: None, broken: 0, deadline: None, keep_partial: false }
    }

    /// SOLIDCRAFT_CLI, else the installed app's.
    pub fn find() -> Option<Self> {
        let env = std::env::var("SOLIDCRAFT_CLI").ok().map(PathBuf::from);
        let installed = PathBuf::from(r"C:\Program Files\SolidCraft\solidcraft-cli.exe");
        [env, Some(installed)].into_iter().flatten().find(|p| p.is_file()).map(|cli| {
            let mut evaluator = Self::new(cli);
            // Leave time to return and write the conversion report and design after a slow eval.
            evaluator.deadline = Some(evaluator.start + Duration::from_secs(270));
            evaluator
        })
    }

    /// Whether the deadline has passed.
    pub fn expired(&self) -> bool {
        self.deadline.is_some_and(|d| Instant::now() >= d)
    }

    fn write(&mut self, design: &Value) -> PathBuf {
        self.n += 1;
        let p = self.dir.join(format!("d{}.solidcraft", self.n % 4));
        let _ = std::fs::write(&p, serde_json::to_vec(design).unwrap());
        p
    }

    fn eval_raw(&self, path: &Path, script: Option<&Path>) -> Option<Value> {
        let mut command = Command::new(&self.cli);
        command.arg("eval").arg(script.unwrap_or(path));
        if script.is_some() {
            command.arg("--in").arg(path);
        }
        let out = output_by(&mut command, self.deadline)?;
        // Failed scripts may still print partial measurements. Plain evaluations
        // retain their timeline errors for the rebuild search to diagnose.
        if script.is_some() && !out.status.success() { return None; }
        serde_json::from_slice(&out.stdout).ok()
    }

    /// The session with this design open, or None where it is to be opened whole.
    fn session(&mut self, design: &Value) -> Option<&mut Session> {
        if self.broken >= SESSION_FAILURES || design["features"].as_array().map_or(0, Vec::len) < SESSION_FEATURES {
            return None;
        }
        let head = head_of(design)?;
        let steps = steps_of(design)?;
        if self.session.as_ref().is_none_or(|s| s.head != head || s.adds > SESSION_ADDS) {
            self.session = Session::start(&self.cli, &self.dir, design, head, self.deadline);
        }
        if let Some(s) = &mut self.session {
            s.deadline = self.deadline;
        }
        match self.session.as_mut().and_then(|s| s.to(steps)) {
            Some(true) => self.session.as_mut(),
            Some(false) => None,
            None => {
                self.fail_session("it ended or a step couldn't be taken back");
                None
            }
        }
    }

    fn fail_session(&mut self, why: &str) {
        if std::env::var_os("SW2SC_TRACE").is_some() {
            eprintln!("trace: session: {why}");
        }
        self.session = None;
        self.broken += 1;
    }

    /// `model.<what>` for each body of the design, the results joined.
    fn per_body(&mut self, design: &Value, what: &str, key: &str) -> Option<Value> {
        if let Some(s) = self.session(design) {
            let all = (|| {
                let m = s.measure()?;
                let mut all = Vec::new();
                for b in m["bodies"].as_array()?.iter().filter(|b| b["name"].is_string()) {
                    let got = s.run(&format!("model.{what}"), json!({"body": b["name"]}))?[key].as_array().cloned().unwrap_or_default();
                    all.extend(crate::verify::of_body(got, &b["name"]));
                }
                Some(all)
            })();
            match all {
                Some(all) => return (!all.is_empty()).then_some(Value::Array(all)),
                None => self.fail_session("its edges or faces couldn't be read"),
            }
        }
        let src = self.write(design);
        let ev = self.eval_raw(&src, None)?;
        let names: Vec<String> = ev["bodies"].as_array()?.iter().filter_map(|b| b["name"].as_str().map(String::from)).collect();
        if names.is_empty() {
            return None;
        }
        let script = self.dir.join("script.json");
        let out = self.dir.join("out.json");
        let cmds: Vec<Value> = names.iter().map(|n| json!({"command": format!("model.{what}"), "params": {"body": n}})).collect();
        std::fs::write(&script, serde_json::to_vec(&json!({"commands": cmds})).ok()?).ok()?;
        let _ = std::fs::remove_file(&out);
        output_by(Command::new(&self.cli).arg("run").arg(&script).arg("--in").arg(&src).arg("--results").arg("--json-out").arg(&out), self.deadline)?;
        let res: Value = serde_json::from_slice(&std::fs::read(&out).ok()?).ok()?;
        let all: Vec<Value> = res.as_array()?.iter().zip(&names)
            .flat_map(|(r, n)| crate::verify::of_body(r[key].as_array().cloned().unwrap_or_default(), &json!(n))).collect();
        Some(Value::Array(all))
    }
}

impl Evaluator for CliEvaluator {
    fn verifies_joint_motion(&self) -> bool { true }
    fn keep_partial(&self) -> bool { self.keep_partial }

    fn evaluate(&mut self, design: &Value) -> Option<Eval> {
        if let Some(s) = self.session(design) {
            match s.measure() {
                Some(d) => return Some(eval_from(&d)),
                None => self.fail_session("it couldn't be measured"),
            }
        }
        let p = self.write(design);
        self.eval_raw(&p, None).map(|d| eval_from(&d))
    }

    fn edges(&mut self, design: &Value) -> Option<Value> {
        self.per_body(design, "edges", "edges")
    }

    fn faces(&mut self, design: &Value) -> Option<Value> {
        self.per_body(design, "faces", "faces")
    }

    fn difference_volume(&mut self, target: &Value, tool: &Value) -> Option<f64> {
        self.difference(target, tool)?["total"]["volume_mm3"].as_f64()
    }

    fn difference_pieces(&mut self, target: &Value, tool: &Value) -> Option<Vec<crate::left_out::Piece>> {
        crate::verify::pieces_from(&self.difference(target, tool)?["bodies"])
    }

    fn out_of_time(&self) -> bool {
        self.expired()
    }

    fn now(&self) -> f64 {
        self.start.elapsed().as_secs_f64()
    }
}

impl CliEvaluator {
    /// Target minus tool, as SolidCraft measures it.
    fn difference(&mut self, target: &Value, tool: &Value) -> Option<Value> {
        let target_path = self.write(target);
        let tool_path = self.write(tool);
        let target_eval = self.eval_raw(&target_path, None)?;
        let tool_eval = self.eval_raw(&tool_path, None)?;
        let valid = |d: &Value| {
            let e = eval_from(d);
            e.errors.is_empty() && e.volume.is_some_and(|v| v.is_finite() && v > 0.0)
        };
        if !valid(&target_eval) || !valid(&tool_eval) { return None; }
        let names = |d: &Value| {
            d["bodies"].as_array().map_or(vec![], |bodies| bodies.iter().filter_map(|b| b["name"].as_str().filter(|n| !n.is_empty()).map(String::from)).collect::<Vec<_>>())
        };
        let target_names = names(&target_eval);
        let tool_names = names(&tool_eval);
        if target_names.len() != 1 || tool_names.len() != 1 {
            return None;
        }
        let tmp = self.dir.join(format!("shape-{}", self.n));
        std::fs::create_dir_all(&tmp).ok()?;
        let result = (|| {
            let insert = tmp.join("insert.json");
            let combined = tmp.join("combined.solidcraft");
            let reply = tmp.join("insert-result.json");
            let script = json!({"commands": [{"command": "component.insert_design", "params": {"path": tool_path, "name": "Reference"}}]});
            std::fs::write(&insert, serde_json::to_vec(&script).ok()?).ok()?;
            let mut command = Command::new(&self.cli);
            command
                .arg("run")
                .arg(&insert)
                .arg("--in")
                .arg(&target_path)
                .arg("--results")
                .arg("--json-out")
                .arg(&reply)
                .arg("--save")
                .arg(&combined);
            let result = output_by(&mut command, self.deadline)?;
            if !result.status.success() {
                return None;
            }
            let inserted: Value = serde_json::from_slice(&std::fs::read(&reply).ok()?).ok()?;
            let created = inserted.as_array()?.last()?.get("created_bodies")?.as_array()?;
            if created.len() != 1 {
                return None;
            }
            let cut = tmp.join("cut.json");
            let script = json!({"commands": [{"command": "solid.combine", "params": {"target": target_names[0], "tools": created, "operation": "cut"}}]});
            std::fs::write(&cut, serde_json::to_vec(&script).ok()?).ok()?;
            let evaluated = self.eval_raw(&combined, Some(&cut))?;
            if !eval_from(&evaluated).errors.is_empty() {
                return None;
            }
            Some(evaluated)
        })();
        let _ = std::fs::remove_dir_all(&tmp);
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_program_still_running_at_the_deadline_is_ended() {
        let mut slow = if cfg!(windows) { Command::new("ping") } else { Command::new("sleep") };
        slow.args(if cfg!(windows) { &["-n", "30", "127.0.0.1"][..] } else { &["30"][..] });
        let t = Instant::now();
        assert!(output_by(&mut slow, Some(t + Duration::from_millis(200))).is_none());
        assert!(t.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn a_finished_part_is_built_step_by_step_and_an_assembly_is_not() {
        let mut part = json!({"format": "f", "name": "P", "units": "mm", "params": [], "metadata": {"a": 1},
            "components": [{"id": 1}], "occurrences": [{"id": 2, "component": 1}], "features": [{"id": 3}], "next_id": 4});
        let head = head_of(&part).expect("a part");
        assert_eq!(head, json!({"format": "f", "units": "mm", "components": part["components"], "occurrences": part["occurrences"]}));
        part["occurrences"] = json!([{"id": 2, "component": 1}, {"id": 5, "component": 1}]);
        assert!(head_of(&part).is_none());
        part["occurrences"] = json!([]);
        part["joints"] = json!([]);
        assert!(head_of(&part).is_none());
    }

    #[test]
    fn a_passed_deadline_stops_the_evaluator() {
        let mut ev = CliEvaluator::new("no-such-program");
        assert!(!ev.out_of_time());
        ev.deadline = Some(Instant::now());
        assert!(ev.expired() && ev.out_of_time());
    }
}
