use super::*;

/// The evaluator as the search uses it: past the time budget it evaluates nothing more, so the
/// loops still running end at once instead of trying every remaining option.
pub(super) struct Timed<'a> {
    pub(super) inner: &'a mut dyn Evaluator,
    /// (shared with the search, which puts it off while it gets further: `Ctx::further`)
    pub(super) deadline: std::rc::Rc<std::cell::Cell<f64>>,
    /// What each design (by its text) evaluated to, and its edges and faces: the search builds
    /// the same partial design again for every way of the features after it.
    pub(super) seen: HashMap<(u8, u64), Option<Value>>,
    pub(super) evals: HashMap<u64, Option<Eval>>,
    /// The designs built last without an error, the newest at the end (`built`).
    pub(super) built: Vec<Value>,
    /// The designs `shape_matches` told from the part.
    pub(super) unlike: HashSet<u64>,
    pub(super) hits: usize,
    pub(super) misses: usize,
}

pub(super) fn key_of(design: &Value) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    design.to_string().hash(&mut h);
    h.finish()
}

/// How many of the designs built last are kept for `Timed::built`.
pub(super) const BUILT: usize = 8;

impl Timed<'_> {
    /// The design to ask for `design`'s edges and faces: one built just before that has the same
    /// solid, `design` having only sketches more. (With every later sketch in it, as a design
    /// waiting for a feature's edges is written, SolidCraft would build that solid once more.)
    pub(super) fn built(&self, design: &Value) -> Value {
        self.built.iter().rev().find(|b| only_sketches_more(b, design)).unwrap_or(design).clone()
    }

    pub(super) fn cached(&mut self, what: u8, design: &Value, f: impl FnOnce(&mut dyn Evaluator, &Value) -> Option<Value>) -> Option<Value> {
        if design.is_null() || self.inner.now() > self.deadline.get() || self.inner.out_of_time() {
            return None;
        }
        let k = (what, key_of(design));
        if let Some(v) = self.seen.get(&k) {
            self.hits += 1;
            return v.clone();
        }
        self.misses += 1;
        let v = f(self.inner, design);
        self.seen.insert(k, v.clone());
        v
    }
}

impl Evaluator for Timed<'_> {
    fn keep_partial(&self) -> bool { self.inner.keep_partial() }
    fn evaluate(&mut self, design: &Value) -> Option<Eval> {
        if design.is_null() || self.inner.now() > self.deadline.get() || self.inner.out_of_time() {
            return None;
        }
        let k = key_of(design);
        if let Some(e) = self.evals.get(&k) {
            self.hits += 1;
            return e.clone();
        }
        self.misses += 1;
        let e = self.inner.evaluate(design);
        if e.as_ref().is_some_and(|e| e.errors.is_empty()) {
            if self.built.len() == BUILT { self.built.remove(0); }
            self.built.push(design.clone());
        }
        self.evals.insert(k, e.clone());
        e
    }
    fn edges(&mut self, design: &Value) -> Option<Value> {
        let design = self.built(design);
        self.cached(1, &design, |ev, d| ev.edges(d))
    }
    fn faces(&mut self, design: &Value) -> Option<Value> {
        let design = self.built(design);
        self.cached(2, &design, |ev, d| ev.faces(d))
    }
    fn difference_volume(&mut self, target: &Value, tool: &Value) -> Option<f64> {
        if self.inner.now() > self.deadline.get() || self.inner.out_of_time() { None } else { self.inner.difference_volume(target, tool) }
    }
    fn difference_pieces(&mut self, target: &Value, tool: &Value) -> Option<Vec<crate::left_out::Piece>> {
        if self.inner.now() > self.deadline.get() || self.inner.out_of_time() { None } else { self.inner.difference_pieces(target, tool) }
    }
    fn shape_matches(&mut self, reference: &Value, candidate: &Value) -> bool {
        if self.inner.now() > self.deadline.get() || self.inner.out_of_time() {
            return false;
        }
        // (a design found not to be the part isn't cut from it again in another pass)
        let k = key_of(candidate);
        if self.unlike.contains(&k) {
            return false;
        }
        let same = self.inner.shape_matches(reference, candidate);
        if !same { self.unlike.insert(k); }
        same
    }
    fn has_evaluated(&self, design: &Value) -> bool {
        self.evals.contains_key(&key_of(design))
    }
    fn may_overrun(&self) -> bool {
        self.inner.may_overrun()
    }
    fn now(&self) -> f64 {
        self.inner.now()
    }
    fn out_of_time(&self) -> bool {
        self.inner.now() > self.deadline.get() || self.inner.out_of_time()
    }
}

impl Drop for Timed<'_> {
    fn drop(&mut self) {
        if std::env::var_os("SW2SC_TRACE").is_some() {
            eprintln!("trace: evaluations: {} from the cache, {} by SolidCraft", self.hits, self.misses);
        }
    }
}
