/// Built-In Modular Static Contract, Totality & Bounds-Check Verifier for ErnosPlain
///
/// Inspired by Rattle/AnTT's contract-first verification model, implemented with
/// ZERO external dependencies so it runs natively inside `ernos` (and mirrors cleanly
/// in self-hosted `epc`):
///
///   - Opaque-by-default modular checking: callers verify against callee `requires`
///     and assume callee `ensures` without unfolding callee bodies.
///   - Path-sensitive integer interval + symbolic relational abstract domain:
///       * exact/interval bounds `[lo, hi]` and `!= 0` tracking
///       * relational comparisons (`i < n`, `a <= b`, `x == y`)
///       * list length facts (`0 <= i < length_list(xs)` / `ep_len(xs)`)
///       * `old(expr)` entry-state snapshots for postconditions
///   - Proves or refutes:
///       * Call-site `requires` preconditions
///       * Return-site `ensures` / `guarantees` postconditions
///       * Loop `invariant` entry checks and `decreases` non-negativity + progress
///       * `total` / `always finishes` rules (proven non-zero div/mod, termination
///         measures on loops & recursion, no non-total or untrusted FFI calls)
///       * Static list bounds proofs (`proven_bounds_spans`) so codegen elides
///         redundant runtime bounds checks!
///   - Declaration-level content-hashed verification cache (opaque callee bodies,
///     transitively invalidated on any contract/axiom edit).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;

use crate::ast::{
    CompOp, Expr, ExprNode, Function, LogicalOp, Op, Program, QuantDomain, Span, Stmt, StmtNode,
};
use crate::mir::{fmt_expr, MirModule};
use crate::proof_kernel::{
    extract_lin_ineqs, prove_comparison, refute_comparison, LinExpr, LinIneq, ProofCertificate,
    ProofKernel, ProofTerm,
};
use crate::smt::{query_smt, SmtMode, SmtOutcome, SmtQueryRecord};
use crate::verify_cache::{
    collect_opaque_hashes, compute_function_cache_key, external_axioms_hash, CachedFunctionProof,
    VerificationCache,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProofStatus {
    Proven,
    Violated(String),
    Unproven(String),
}

#[derive(Debug, Clone)]
pub struct VerifyError {
    pub code: &'static str,
    pub message: String,
    pub span: Span,
    pub hint: Option<String>,
    pub fn_name: String,
    pub obligation: String,
}

#[derive(Debug, Clone, Default)]
pub struct VerificationResult {
    pub errors: Vec<VerifyError>,
    pub warnings: Vec<VerifyError>,
    /// Spans `(line, col)` of `get_list`/`set_list` calls proven statically in-bounds.
    pub proven_bounds_spans: HashSet<(usize, usize)>,
    /// Spans `(line, col)` of `requires`/`ensures`/`invariant`/`assert` statically proven.
    pub proven_contract_spans: HashSet<(usize, usize)>,
    /// Spans `(line, col)` of `/` or `%` proven statically non-zero.
    pub proven_div_spans: HashSet<(usize, usize)>,
    /// Spans `(line, col)` of `+`/`-`/`*`/unary `-` proven overflow-free over `i64`.
    pub proven_overflow_spans: HashSet<(usize, usize)>,
    /// Unproven axioms encountered/used (body-less `Lemma`, `trusted external define`).
    pub axioms_used: Vec<String>,
    pub functions_verified: usize,
    pub cache_hits: usize,
    pub obligations_proven: usize,
    pub obligations_runtime_checked: usize,
    /// Machine-checkable ErnosTT proof certificates checked by `ProofKernel`.
    pub certificates: Vec<ProofCertificate>,
    pub kernel_checked_count: usize,
    /// SMT-LIB2 queries emitted/discharged (for `--emit-smt` auditing).
    pub smt_queries: Vec<SmtQueryRecord>,
}

#[derive(Debug, Clone, Copy, Default)]
struct Interval {
    min: Option<i64>,
    max: Option<i64>,
    non_zero: bool,
}

impl Interval {
    fn exact(v: i64) -> Self {
        Self { min: Some(v), max: Some(v), non_zero: v != 0 }
    }

    fn top() -> Self {
        Self::default()
    }

    fn is_definitely_nonzero(&self) -> bool {
        self.non_zero
            || self.min.is_some_and(|m| m > 0)
            || self.max.is_some_and(|m| m < 0)
    }

    fn is_definitely_zero(&self) -> bool {
        self.min == Some(0) && self.max == Some(0)
    }

    fn tighten_min(&mut self, lo: i64) {
        self.min = Some(match self.min {
            Some(cur) => cur.max(lo),
            None => lo,
        });
        if lo > 0 { self.non_zero = true; }
    }

    fn tighten_max(&mut self, hi: i64) {
        self.max = Some(match self.max {
            Some(cur) => cur.min(hi),
            None => hi,
        });
        if hi < 0 { self.non_zero = true; }
    }

    fn join(a: Self, b: Self) -> Self {
        let min = match (a.min, b.min) {
            (Some(x), Some(y)) => Some(x.min(y)),
            _ => None,
        };
        let max = match (a.max, b.max) {
            (Some(x), Some(y)) => Some(x.max(y)),
            _ => None,
        };
        let non_zero = a.is_definitely_nonzero() && b.is_definitely_nonzero();
        Self { min, max, non_zero }
    }

    fn meet(a: Self, b: Self) -> Self {
        let min = match (a.min, b.min) {
            (Some(x), Some(y)) => Some(x.max(y)),
            (Some(x), None) | (None, Some(x)) => Some(x),
            (None, None) => None,
        };
        let max = match (a.max, b.max) {
            (Some(x), Some(y)) => Some(x.min(y)),
            (Some(x), None) | (None, Some(x)) => Some(x),
            (None, None) => None,
        };
        let non_zero = a.is_definitely_nonzero() || b.is_definitely_nonzero()
            || min.is_some_and(|m| m > 0) || max.is_some_and(|m| m < 0);
        Self { min, max, non_zero }
    }

    fn add(a: Self, b: Self) -> Self {
        let min = match (a.min, b.min) {
            (Some(x), Some(y)) => x.checked_add(y),
            _ => None,
        };
        let max = match (a.max, b.max) {
            (Some(x), Some(y)) => x.checked_add(y),
            _ => None,
        };
        let mut r = Self { min, max, non_zero: false };
        if r.min.is_some_and(|m| m > 0) || r.max.is_some_and(|m| m < 0) {
            r.non_zero = true;
        }
        r
    }

    fn sub(a: Self, b: Self) -> Self {
        let min = match (a.min, b.max) {
            (Some(x), Some(y)) => x.checked_sub(y),
            _ => None,
        };
        let max = match (a.max, b.min) {
            (Some(x), Some(y)) => x.checked_sub(y),
            _ => None,
        };
        let mut r = Self { min, max, non_zero: false };
        if r.min.is_some_and(|m| m > 0) || r.max.is_some_and(|m| m < 0) {
            r.non_zero = true;
        }
        r
    }

    fn mul(a: Self, b: Self) -> Self {
        if a.is_definitely_zero() || b.is_definitely_zero() {
            return Self::exact(0);
        }
        let (min, max) = match (a.min, a.max, b.min, b.max) {
            (Some(a0), Some(a1), Some(b0), Some(b1)) => {
                let prods = [
                    a0.checked_mul(b0),
                    a0.checked_mul(b1),
                    a1.checked_mul(b0),
                    a1.checked_mul(b1),
                ];
                if prods.iter().all(|p| p.is_some()) {
                    let vals: Vec<i64> = prods.into_iter().flatten().collect();
                    (vals.iter().copied().min(), vals.iter().copied().max())
                } else {
                    (None, None)
                }
            }
            (Some(a0), _, Some(b0), _) if a0 >= 0 && b0 >= 0 => (a0.checked_mul(b0), None),
            _ => (None, None),
        };
        let non_zero = a.is_definitely_nonzero() && b.is_definitely_nonzero();
        Self { min, max, non_zero }
    }

    fn div(a: Self, b: Self) -> Self {
        if let (Some(a0), Some(a1), Some(b0), Some(b1)) = (a.min, a.max, b.min, b.max) {
            if a0 == a1 && b0 == b1 && b0 != 0 {
                if let Some(q) = a0.checked_div(b0) {
                    return Self::exact(q);
                }
            }
        }
        if a.min.is_some_and(|m| m >= 0) && b.min.is_some_and(|m| m >= 1) {
            let max = match (a.max, b.min) {
                (Some(hi), Some(blo)) if blo > 0 => Some(hi / blo),
                _ => a.max,
            };
            return Self { min: Some(0), max, non_zero: false };
        }
        Self::top()
    }

    fn rem(a: Self, b: Self) -> Self {
        if let (Some(a0), Some(a1), Some(b0), Some(b1)) = (a.min, a.max, b.min, b.max) {
            if a0 == a1 && b0 == b1 && b0 != 0 {
                if let Some(r) = a0.checked_rem(b0) {
                    return Self::exact(r);
                }
            }
        }
        if a.min.is_some_and(|m| m >= 0) && b.min.is_some_and(|m| m >= 1) {
            let max = b.max.map(|hi| hi.saturating_sub(1));
            return Self { min: Some(0), max, non_zero: false };
        }
        Self::top()
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct FloatInterval {
    min: Option<f64>,
    max: Option<f64>,
    finite: bool,
    non_zero: bool,
}

impl FloatInterval {
    fn exact(v: f64) -> Self {
        if v.is_finite() {
            Self { min: Some(v), max: Some(v), finite: true, non_zero: v != 0.0 }
        } else {
            Self::default()
        }
    }

    fn is_definitely_nonzero(&self) -> bool {
        self.non_zero
            || self.min.is_some_and(|m| m > 0.0)
            || self.max.is_some_and(|m| m < 0.0)
    }

    fn tighten_min(&mut self, lo: f64) {
        if !lo.is_finite() {
            return;
        }
        self.min = Some(match self.min {
            Some(cur) => cur.max(lo),
            None => lo,
        });
        if lo > 0.0 {
            self.non_zero = true;
        }
    }

    fn tighten_max(&mut self, hi: f64) {
        if !hi.is_finite() {
            return;
        }
        self.max = Some(match self.max {
            Some(cur) => cur.min(hi),
            None => hi,
        });
        if hi < 0.0 {
            self.non_zero = true;
        }
    }

    fn join(a: Self, b: Self) -> Self {
        let min = match (a.min, b.min) {
            (Some(x), Some(y)) => Some(x.min(y)),
            _ => None,
        };
        let max = match (a.max, b.max) {
            (Some(x), Some(y)) => Some(x.max(y)),
            _ => None,
        };
        Self {
            min,
            max,
            finite: a.finite && b.finite,
            non_zero: a.is_definitely_nonzero() && b.is_definitely_nonzero(),
        }
    }

    fn add(a: Self, b: Self) -> Self {
        let min = match (a.min, b.min) {
            (Some(x), Some(y)) if (x + y).is_finite() => Some(x + y),
            _ => None,
        };
        let max = match (a.max, b.max) {
            (Some(x), Some(y)) if (x + y).is_finite() => Some(x + y),
            _ => None,
        };
        let finite = a.finite && b.finite && min.is_some() && max.is_some();
        let non_zero = min.is_some_and(|m| m > 0.0) || max.is_some_and(|m| m < 0.0);
        Self { min, max, finite, non_zero }
    }

    fn sub(a: Self, b: Self) -> Self {
        let min = match (a.min, b.max) {
            (Some(x), Some(y)) if (x - y).is_finite() => Some(x - y),
            _ => None,
        };
        let max = match (a.max, b.min) {
            (Some(x), Some(y)) if (x - y).is_finite() => Some(x - y),
            _ => None,
        };
        let finite = a.finite && b.finite && min.is_some() && max.is_some();
        let non_zero = min.is_some_and(|m| m > 0.0) || max.is_some_and(|m| m < 0.0);
        Self { min, max, finite, non_zero }
    }

    fn mul(a: Self, b: Self) -> Self {
        let (min, max) = match (a.min, a.max, b.min, b.max) {
            (Some(a0), Some(a1), Some(b0), Some(b1)) => {
                let ps = [a0 * b0, a0 * b1, a1 * b0, a1 * b1];
                if ps.iter().all(|v| v.is_finite()) {
                    let lo = ps.iter().copied().fold(f64::INFINITY, f64::min);
                    let hi = ps.iter().copied().fold(f64::NEG_INFINITY, f64::max);
                    (Some(lo), Some(hi))
                } else {
                    (None, None)
                }
            }
            (Some(a0), _, Some(b0), _) if a0 >= 0.0 && b0 >= 0.0 && (a0 * b0).is_finite() => {
                (Some(a0 * b0), None)
            }
            _ => (None, None),
        };
        let finite = a.finite && b.finite && min.is_some() && max.is_some();
        let non_zero = a.is_definitely_nonzero() && b.is_definitely_nonzero();
        Self { min, max, finite, non_zero }
    }

    fn div(a: Self, b: Self) -> Self {
        if a.min.is_some_and(|m| m >= 0.0) && b.min.is_some_and(|m| m > 0.0) {
            let max = match (a.max, b.min) {
                (Some(hi), Some(blo)) if blo > 0.0 && (hi / blo).is_finite() => Some(hi / blo),
                _ => None,
            };
            let min = match (a.min, b.max) {
                (Some(lo), Some(bhi)) if bhi > 0.0 && (lo / bhi).is_finite() => Some(lo / bhi),
                _ => Some(0.0),
            };
            let finite = a.finite && b.finite && max.is_some();
            let non_zero = min.is_some_and(|m| m > 0.0);
            return Self { min, max, finite, non_zero };
        }
        Self::default()
    }
}

#[derive(Debug, Clone)]
struct FactEnv {
    intervals: HashMap<String, Interval>,
    /// IEEE-754 finite/bounded float intervals.
    float_intervals: HashMap<String, FloatInterval>,
    /// Symbolic relational facts: `(lhs_key, op, rhs_key)`
    /// Keys are canonical expression strings (`x`, `acc.balance`, `len(xs)`, `old(acc.balance)`).
    relations: HashSet<(String, &'static str, String)>,
    /// Known list lengths: `list_key -> Interval`
    list_lens: HashMap<String, Interval>,
    /// Symbolic alias / equality bindings: `var -> canonical expr` (e.g. `result -> old(bal) - amt`)
    expr_defs: HashMap<String, Expr>,
    /// Multi-variable affine integer inequalities (`expr <= 0`) for `ProofKernel` LIA solver.
    lin_hyps: Vec<LinIneq>,
    /// Raw assumed boolean expressions (for SMT-LIB2 translation).
    raw_hyps: Vec<Expr>,
    /// Assumed universal quantifiers `(bound_var, domain, body)` for pattern instantiation.
    quant_facts: Vec<(String, QuantDomain, Expr)>,
    /// Structural subterm ordering for inductive enum recursion: `child_var -> parent_var`.
    structural_subterms: HashMap<String, String>,
    /// Monotonic SSA rename counter for preserving pre-assignment facts in `lin_hyps`.
    ssa_counter: usize,
    /// False after an unconditional `return`/`break` along this path.
    reachable: bool,
}

impl Default for FactEnv {
    fn default() -> Self {
        Self {
            intervals: HashMap::new(),
            float_intervals: HashMap::new(),
            relations: HashSet::new(),
            list_lens: HashMap::new(),
            expr_defs: HashMap::new(),
            lin_hyps: Vec::new(),
            raw_hyps: Vec::new(),
            quant_facts: Vec::new(),
            structural_subterms: HashMap::new(),
            ssa_counter: 0,
            reachable: true,
        }
    }
}

impl FactEnv {
    fn key_of(expr: &Expr) -> Option<String> {
        match &expr.node {
            ExprNode::Identifier(n) => Some(n.clone()),
            ExprNode::FieldAccess(o, f) => Some(format!("{}.{}", Self::key_of(o)?, f)),
            ExprNode::Old(inner) => Some(format!("old({})", Self::key_of(inner)?)),
            ExprNode::Call(fname, args)
                if matches!(fname.as_str(), "length_list" | "ep_len" | "string_length" | "utf8_length")
                    && args.len() == 1 =>
            {
                Some(format!("len({})", Self::key_of(&args[0])?))
            }
            _ => None,
        }
    }

    fn eval_float_interval(&self, expr: &Expr) -> FloatInterval {
        match &expr.node {
            ExprNode::FloatLiteral(f) => FloatInterval::exact(*f),
            ExprNode::Identifier(n) => {
                if let Some(&fiv) = self.float_intervals.get(n) {
                    return fiv;
                }
                if let Some(def) = self.expr_defs.get(n) {
                    return self.eval_float_interval(def);
                }
                FloatInterval::default()
            }
            ExprNode::FieldAccess(_, _) | ExprNode::Old(_) => {
                if let Some(k) = Self::key_of(expr) {
                    if let Some(&fiv) = self.float_intervals.get(&k) {
                        return fiv;
                    }
                }
                FloatInterval::default()
            }
            ExprNode::Call(fname, args) if fname == "int_to_float" && args.len() == 1 => {
                let iv = self.eval_interval(&args[0]);
                FloatInterval {
                    min: iv.min.map(|x| x as f64),
                    max: iv.max.map(|x| x as f64),
                    finite: true,
                    non_zero: iv.is_definitely_nonzero(),
                }
            }
            ExprNode::UnaryNeg(inner) => {
                let f = self.eval_float_interval(inner);
                FloatInterval {
                    min: f.max.map(|x| -x),
                    max: f.min.map(|x| -x),
                    finite: f.finite,
                    non_zero: f.non_zero,
                }
            }
            ExprNode::Binary(l, op, r) => {
                let a = self.eval_float_interval(l);
                let b = self.eval_float_interval(r);
                match op {
                    Op::Add => FloatInterval::add(a, b),
                    Op::Sub => FloatInterval::sub(a, b),
                    Op::Mul => FloatInterval::mul(a, b),
                    Op::Div => FloatInterval::div(a, b),
                    Op::Mod => FloatInterval::default(),
                }
            }
            _ => FloatInterval::default(),
        }
    }

    fn has_float_signal(&self, expr: &Expr) -> bool {
        match &expr.node {
            ExprNode::FloatLiteral(_) => true,
            ExprNode::Identifier(n) => self.float_intervals.contains_key(n),
            ExprNode::Call(fname, _) if fname == "int_to_float" => true,
            ExprNode::Binary(l, _, r) => self.has_float_signal(l) || self.has_float_signal(r),
            ExprNode::UnaryNeg(i) => self.has_float_signal(i),
            _ => false,
        }
    }

    fn assume_float_comp(&mut self, l: &Expr, op: CompOp, r: &Expr) {
        if !self.has_float_signal(l) && !self.has_float_signal(r) {
            return;
        }
        let lf = self.eval_float_interval(l);
        let rf = self.eval_float_interval(r);
        if let Some(lk) = Self::key_of(l) {
            let entry = self.float_intervals.entry(lk).or_default();
            match op {
                CompOp::GreaterThan => {
                    if let Some(rmin) = rf.min {
                        entry.tighten_min(rmin);
                        if rmin >= 0.0 {
                            entry.non_zero = true;
                            entry.tighten_min(rmin + f64::MIN_POSITIVE);
                        }
                        if rf.finite { entry.finite = true; }
                    }
                }
                CompOp::GreaterEqual => {
                    if let Some(rmin) = rf.min {
                        entry.tighten_min(rmin);
                    }
                }
                CompOp::LessThan => {
                    if let Some(rmax) = rf.max {
                        entry.tighten_max(rmax);
                        if rmax <= 0.0 {
                            entry.non_zero = true;
                            entry.tighten_max(rmax - f64::MIN_POSITIVE);
                        }
                        if rf.finite { entry.finite = true; }
                    }
                }
                CompOp::LessEqual => {
                    if let Some(rmax) = rf.max {
                        entry.tighten_max(rmax);
                    }
                }
                CompOp::Equals => {
                    if let Some(rmin) = rf.min { entry.tighten_min(rmin); }
                    if let Some(rmax) = rf.max { entry.tighten_max(rmax); }
                    if rf.finite { entry.finite = true; }
                    if rf.is_definitely_nonzero() { entry.non_zero = true; }
                }
                CompOp::NotEquals => {
                    if rf.min == Some(0.0) && rf.max == Some(0.0) {
                        entry.non_zero = true;
                    }
                }
            }
            if entry.min.is_some() && entry.max.is_some() {
                entry.finite = true;
            }
        }
        if let Some(rk) = Self::key_of(r) {
            let flipped = flip_comp(op);
            let entry = self.float_intervals.entry(rk).or_default();
            match flipped {
                CompOp::GreaterThan => {
                    if let Some(lmin) = lf.min {
                        entry.tighten_min(lmin);
                        if lmin >= 0.0 {
                            entry.non_zero = true;
                            entry.tighten_min(lmin + f64::MIN_POSITIVE);
                        }
                    }
                }
                CompOp::GreaterEqual => {
                    if let Some(lmin) = lf.min { entry.tighten_min(lmin); }
                }
                CompOp::LessThan => {
                    if let Some(lmax) = lf.max {
                        entry.tighten_max(lmax);
                        if lmax <= 0.0 {
                            entry.non_zero = true;
                            entry.tighten_max(lmax - f64::MIN_POSITIVE);
                        }
                    }
                }
                CompOp::LessEqual => {
                    if let Some(lmax) = lf.max { entry.tighten_max(lmax); }
                }
                _ => {}
            }
            if entry.min.is_some() && entry.max.is_some() {
                entry.finite = true;
            }
        }
    }

    fn check_float_comp(&self, l: &Expr, op: CompOp, r: &Expr) -> Option<(ProofStatus, Option<ProofTerm>)> {
        if !self.has_float_signal(l) && !self.has_float_signal(r) {
            return None;
        }
        let a = self.eval_float_interval(l);
        let b = self.eval_float_interval(r);
        let mk_cert = |f: FloatInterval, e: &Expr, nz: bool| ProofTerm::FloatFinite {
            expr_text: fmt_expr(e),
            min: f.min,
            max: f.max,
            non_zero: nz,
        };
        match op {
            CompOp::GreaterEqual => {
                if let (Some(amin), Some(bmax)) = (a.min, b.max) {
                    if amin >= bmax {
                        return Some((ProofStatus::Proven, Some(mk_cert(a, l, false))));
                    }
                }
                if let (Some(amax), Some(bmin)) = (a.max, b.min) {
                    if amax < bmin {
                        return Some((ProofStatus::Violated(format!("float contradiction: max {} < min {}", amax, bmin)), None));
                    }
                }
            }
            CompOp::GreaterThan => {
                if let (Some(amin), Some(bmax)) = (a.min, b.max) {
                    if amin > bmax {
                        return Some((ProofStatus::Proven, Some(mk_cert(a, l, bmax >= 0.0))));
                    }
                }
                if let (Some(amax), Some(bmin)) = (a.max, b.min) {
                    if amax <= bmin {
                        return Some((ProofStatus::Violated(format!("float contradiction: max {} <= min {}", amax, bmin)), None));
                    }
                }
            }
            CompOp::LessEqual => {
                if let (Some(amax), Some(bmin)) = (a.max, b.min) {
                    if amax <= bmin {
                        return Some((ProofStatus::Proven, Some(mk_cert(a, l, false))));
                    }
                }
                if let (Some(amin), Some(bmax)) = (a.min, b.max) {
                    if amin > bmax {
                        return Some((ProofStatus::Violated(format!("float contradiction: min {} > max {}", amin, bmax)), None));
                    }
                }
            }
            CompOp::LessThan => {
                if let (Some(amax), Some(bmin)) = (a.max, b.min) {
                    if amax < bmin {
                        return Some((ProofStatus::Proven, Some(mk_cert(a, l, false))));
                    }
                }
                if let (Some(amin), Some(bmax)) = (a.min, b.max) {
                    if amin >= bmax {
                        return Some((ProofStatus::Violated(format!("float contradiction: min {} >= max {}", amin, bmax)), None));
                    }
                }
            }
            CompOp::NotEquals => {
                let r_is_zero = (b.min == Some(0.0) && b.max == Some(0.0))
                    || matches!(r.node, ExprNode::Integer(0));
                let l_is_zero = (a.min == Some(0.0) && a.max == Some(0.0))
                    || matches!(l.node, ExprNode::Integer(0));
                if r_is_zero && a.is_definitely_nonzero() {
                    let nz_bound = a.min.is_some_and(|m| m > 0.0) || a.max.is_some_and(|m| m < 0.0);
                    return Some((ProofStatus::Proven, Some(mk_cert(a, l, nz_bound))));
                }
                if l_is_zero && b.is_definitely_nonzero() {
                    let nz_bound = b.min.is_some_and(|m| m > 0.0) || b.max.is_some_and(|m| m < 0.0);
                    return Some((ProofStatus::Proven, Some(mk_cert(b, r, nz_bound))));
                }
            }
            CompOp::Equals => {}
        }
        None
    }

    fn is_structural_descendant<'a>(&'a self, mut var: &'a str, ancestor: &str) -> bool {
        let mut hops = 0;
        while let Some(parent) = self.structural_subterms.get(var) {
            if parent == ancestor {
                return true;
            }
            var = parent.as_str();
            hops += 1;
            if hops > 32 {
                break;
            }
        }
        false
    }

    /// Sound Non-Linear Integer Arithmetic (NIA) proof search backed by `ErnosTT` proof terms:
    ///   - Squares: `e * e >= 0`, `e * e > 0` (when `e != 0`), `e * e + k > 0` (`k > 0`), `a*a + b*b >= 0`
    ///   - Product signs: `a >= 0 /\ b >= 0 => a * b >= 0`, `a > 0 /\ b > 0 => a * b > 0`, `a < 0 /\ b < 0 => a * b > 0`
    ///   - Monotonicity: `a <= b /\ c >= 0 => a * c <= b * c`, `a < b /\ c > 0 => a * c < b * c`
    fn try_prove_nonlinear(&self, l: &Expr, op: CompOp, r: &Expr, smt_mode: SmtMode) -> Option<ProofTerm> {
        let l_exp = self.expand_expr(l, 2);
        let r_exp = self.expand_expr(r, 2);
        // Normalize `0 <= rhs` -> `rhs >= 0`, etc.
        let (lhs, cmp, rhs) = match (&l_exp.node, op) {
            (ExprNode::Integer(0), CompOp::LessEqual) => (&r_exp, CompOp::GreaterEqual, &l_exp),
            (ExprNode::Integer(0), CompOp::LessThan) => (&r_exp, CompOp::GreaterThan, &l_exp),
            _ => (&l_exp, op, &r_exp),
        };
        let is_zero = matches!(rhs.node, ExprNode::Integer(0));

        // Rule 1: Square non-negativity & positivity (`e * e >= 0`, `e * e > 0`, `e * e + k > 0`, `a*a + b*b >= 0`)
        if is_zero && matches!(cmp, CompOp::GreaterEqual | CompOp::GreaterThan) {
            let strict = cmp == CompOp::GreaterThan;
            if let Some(pf) = self.prove_nonneg_sum_of_squares(lhs, strict, smt_mode) {
                return Some(pf);
            }
        }

        // Rule 2: Product sign rules (`a * b >= 0`, `a * b > 0`)
        if is_zero && matches!(cmp, CompOp::GreaterEqual | CompOp::GreaterThan) {
            if let ExprNode::Binary(a, Op::Mul, b) = &lhs.node {
                let z = Expr::new(ExprNode::Integer(0));
                if cmp == CompOp::GreaterThan {
                    let a_gt = Expr::new(ExprNode::Comparison(a.clone(), CompOp::GreaterThan, Box::new(z.clone())));
                    let b_gt = Expr::new(ExprNode::Comparison(b.clone(), CompOp::GreaterThan, Box::new(z.clone())));
                    let (sa, pa, _) = self.check_with_proof(&a_gt, smt_mode);
                    let (sb, pb, _) = self.check_with_proof(&b_gt, smt_mode);
                    if matches!(sa, ProofStatus::Proven) && matches!(sb, ProofStatus::Proven) {
                        return Some(ProofTerm::MulSignMonotone {
                            lhs_text: fmt_expr(a),
                            rhs_text: fmt_expr(b),
                            kind: "pos_pos",
                            left_proof: Box::new(pa.unwrap_or(ProofTerm::TrivialTrue)),
                            right_proof: Box::new(pb.unwrap_or(ProofTerm::TrivialTrue)),
                        });
                    }
                    let a_lt = Expr::new(ExprNode::Comparison(a.clone(), CompOp::LessThan, Box::new(z.clone())));
                    let b_lt = Expr::new(ExprNode::Comparison(b.clone(), CompOp::LessThan, Box::new(z)));
                    let (sa2, pa2, _) = self.check_with_proof(&a_lt, smt_mode);
                    let (sb2, pb2, _) = self.check_with_proof(&b_lt, smt_mode);
                    if matches!(sa2, ProofStatus::Proven) && matches!(sb2, ProofStatus::Proven) {
                        return Some(ProofTerm::MulSignMonotone {
                            lhs_text: fmt_expr(a),
                            rhs_text: fmt_expr(b),
                            kind: "neg_neg",
                            left_proof: Box::new(pa2.unwrap_or(ProofTerm::TrivialTrue)),
                            right_proof: Box::new(pb2.unwrap_or(ProofTerm::TrivialTrue)),
                        });
                    }
                } else {
                    let a_ge = Expr::new(ExprNode::Comparison(a.clone(), CompOp::GreaterEqual, Box::new(z.clone())));
                    let b_ge = Expr::new(ExprNode::Comparison(b.clone(), CompOp::GreaterEqual, Box::new(z.clone())));
                    let (sa, pa, _) = self.check_with_proof(&a_ge, smt_mode);
                    let (sb, pb, _) = self.check_with_proof(&b_ge, smt_mode);
                    if matches!(sa, ProofStatus::Proven) && matches!(sb, ProofStatus::Proven) {
                        return Some(ProofTerm::MulSignMonotone {
                            lhs_text: fmt_expr(a),
                            rhs_text: fmt_expr(b),
                            kind: "nonneg_nonneg",
                            left_proof: Box::new(pa.unwrap_or(ProofTerm::TrivialTrue)),
                            right_proof: Box::new(pb.unwrap_or(ProofTerm::TrivialTrue)),
                        });
                    }
                    let a_le = Expr::new(ExprNode::Comparison(a.clone(), CompOp::LessEqual, Box::new(z.clone())));
                    let b_le = Expr::new(ExprNode::Comparison(b.clone(), CompOp::LessEqual, Box::new(z)));
                    let (sa2, pa2, _) = self.check_with_proof(&a_le, smt_mode);
                    let (sb2, pb2, _) = self.check_with_proof(&b_le, smt_mode);
                    if matches!(sa2, ProofStatus::Proven) && matches!(sb2, ProofStatus::Proven) {
                        return Some(ProofTerm::MulSignMonotone {
                            lhs_text: fmt_expr(a),
                            rhs_text: fmt_expr(b),
                            kind: "neg_neg",
                            left_proof: Box::new(pa2.unwrap_or(ProofTerm::TrivialTrue)),
                            right_proof: Box::new(pb2.unwrap_or(ProofTerm::TrivialTrue)),
                        });
                    }
                }
            }
        }

        // Rule 3: Multiplication monotonicity (`a * c <= b * c` when `a <= b /\ c >= 0`, etc.)
        if matches!(cmp, CompOp::LessEqual | CompOp::LessThan | CompOp::GreaterEqual | CompOp::GreaterThan) {
            if let (ExprNode::Binary(la, Op::Mul, lb), ExprNode::Binary(ra, Op::Mul, rb)) = (&lhs.node, &rhs.node) {
                let pairs = [
                    (la.as_ref(), ra.as_ref(), lb.as_ref(), rb.as_ref()),
                    (lb.as_ref(), rb.as_ref(), la.as_ref(), ra.as_ref()),
                    (la.as_ref(), rb.as_ref(), lb.as_ref(), ra.as_ref()),
                    (lb.as_ref(), ra.as_ref(), la.as_ref(), rb.as_ref()),
                ];
                let z = Expr::new(ExprNode::Integer(0));
                for (u, v, c1, c2) in pairs {
                    if fmt_expr(c1) == fmt_expr(c2) {
                        let strict = matches!(cmp, CompOp::LessThan | CompOp::GreaterThan);
                        let c_cond = Expr::new(ExprNode::Comparison(
                            Box::new(c1.clone()),
                            if strict { CompOp::GreaterThan } else { CompOp::GreaterEqual },
                            Box::new(z.clone()),
                        ));
                        let uv_cond = Expr::new(ExprNode::Comparison(Box::new(u.clone()), cmp, Box::new(v.clone())));
                        let (sc, pc, _) = self.check_with_proof(&c_cond, smt_mode);
                        let (suv, puv, _) = self.check_with_proof(&uv_cond, smt_mode);
                        if matches!(sc, ProofStatus::Proven) && matches!(suv, ProofStatus::Proven) {
                            return Some(ProofTerm::MulSignMonotone {
                                lhs_text: fmt_expr(lhs),
                                rhs_text: fmt_expr(rhs),
                                kind: if strict { "monotone_pos" } else { "monotone_nonneg" },
                                left_proof: Box::new(puv.unwrap_or(ProofTerm::TrivialTrue)),
                                right_proof: Box::new(pc.unwrap_or(ProofTerm::TrivialTrue)),
                            });
                        }
                    }
                }
            }
        }
        None
    }

    fn prove_nonneg_sum_of_squares(&self, expr: &Expr, strict: bool, smt_mode: SmtMode) -> Option<ProofTerm> {
        match &expr.node {
            ExprNode::Binary(a, Op::Mul, b) if fmt_expr(a) == fmt_expr(b) => {
                if !strict {
                    Some(ProofTerm::SquareNonNeg {
                        expr_text: fmt_expr(a),
                        strict: false,
                        nonzero_proof: None,
                    })
                } else {
                    let nz = Expr::new(ExprNode::Comparison(
                        a.clone(),
                        CompOp::NotEquals,
                        Box::new(Expr::new(ExprNode::Integer(0))),
                    ));
                    let (st, pf, _) = self.check_with_proof(&nz, smt_mode);
                    if matches!(st, ProofStatus::Proven) {
                        Some(ProofTerm::SquareNonNeg {
                            expr_text: fmt_expr(a),
                            strict: true,
                            nonzero_proof: Some(Box::new(pf.unwrap_or(ProofTerm::TrivialTrue))),
                        })
                    } else {
                        None
                    }
                }
            }
            ExprNode::Binary(l, Op::Add, r) => {
                // `sq + k > 0` when `sq >= 0` and `k > 0`, or `sq1 + sq2 >= 0`
                let lv = self.eval_interval(l);
                let rv = self.eval_interval(r);
                if let Some(p_l) = self.prove_nonneg_sum_of_squares(l, false, smt_mode) {
                    if strict && rv.min.is_some_and(|m| m > 0) {
                        return Some(ProofTerm::AndIntro(Box::new(p_l), Box::new(ProofTerm::TrivialTrue)));
                    }
                    if !strict && rv.min.is_some_and(|m| m >= 0) {
                        return Some(ProofTerm::AndIntro(Box::new(p_l), Box::new(ProofTerm::TrivialTrue)));
                    }
                    if let Some(p_r) = self.prove_nonneg_sum_of_squares(r, strict, smt_mode) {
                        return Some(ProofTerm::AndIntro(Box::new(p_l), Box::new(p_r)));
                    }
                }
                if let Some(p_r) = self.prove_nonneg_sum_of_squares(r, false, smt_mode) {
                    if strict && lv.min.is_some_and(|m| m > 0) {
                        return Some(ProofTerm::AndIntro(Box::new(ProofTerm::TrivialTrue), Box::new(p_r)));
                    }
                    if !strict && lv.min.is_some_and(|m| m >= 0) {
                        return Some(ProofTerm::AndIntro(Box::new(ProofTerm::TrivialTrue), Box::new(p_r)));
                    }
                }
                None
            }
            _ => None,
        }
    }

    fn eval_interval(&self, expr: &Expr) -> Interval {
        match &expr.node {
            ExprNode::Integer(n) => Interval::exact(*n),
            ExprNode::BoolLiteral(b) => Interval::exact(if *b { 1 } else { 0 }),
            ExprNode::Identifier(n) => {
                if let Some(&iv) = self.intervals.get(n) {
                    return iv;
                }
                if let Some(def) = self.expr_defs.get(n) {
                    return self.eval_interval(def);
                }
                Interval::top()
            }
            ExprNode::FieldAccess(_, _) | ExprNode::Old(_) => {
                if let Some(k) = Self::key_of(expr) {
                    if let Some(&iv) = self.intervals.get(&k) {
                        return iv;
                    }
                }
                Interval::top()
            }
            ExprNode::Call(fname, args)
                if matches!(fname.as_str(), "length_list" | "ep_len" | "string_length" | "utf8_length")
                    && args.len() == 1 =>
            {
                if let Some(lk) = Self::key_of(&args[0]) {
                    if let Some(&iv) = self.list_lens.get(&lk) {
                        return iv;
                    }
                    let full_key = format!("len({})", lk);
                    if let Some(&iv) = self.intervals.get(&full_key) {
                        return iv;
                    }
                }
                // Lengths are always >= 0
                let mut iv = Interval::top();
                iv.tighten_min(0);
                iv
            }
            ExprNode::Call(fname, args) if fname == "ep_abs" && args.len() == 1 => {
                let inner = self.eval_interval(&args[0]);
                let mut iv = Interval::top();
                iv.tighten_min(0);
                if inner.is_definitely_nonzero() {
                    iv.tighten_min(1);
                }
                iv
            }
            ExprNode::UnaryNeg(inner) => {
                let iv = self.eval_interval(inner);
                let min = iv.max.and_then(|x| x.checked_neg());
                let max = iv.min.and_then(|x| x.checked_neg());
                Interval { min, max, non_zero: iv.non_zero }
            }
            ExprNode::Binary(l, op, r) => {
                let a = self.eval_interval(l);
                let b = self.eval_interval(r);
                match op {
                    Op::Add => Interval::add(a, b),
                    Op::Sub => Interval::sub(a, b),
                    Op::Mul => {
                        let mut r_iv = Interval::mul(a, b);
                        if fmt_expr(l) == fmt_expr(r) {
                            r_iv.tighten_min(0);
                        }
                        r_iv
                    }
                    Op::Div => Interval::div(a, b),
                    Op::Mod => Interval::rem(a, b),
                }
            }
            _ => Interval::top(),
        }
    }

    fn add_lin_ineq(&mut self, ineq: LinIneq) {
        if ineq.expr.is_constant() {
            return;
        }
        if !self.lin_hyps.contains(&ineq) && self.lin_hyps.len() < 72 {
            self.lin_hyps.push(ineq);
        }
    }

    fn ensure_list_len_nonneg(&mut self, expr: &Expr) {
        match &expr.node {
            ExprNode::Call(fname, args)
                if matches!(fname.as_str(), "length_list" | "ep_len" | "string_length" | "utf8_length")
                    && args.len() == 1 =>
            {
                if let Some(lk) = Self::key_of(&args[0]) {
                    let len_var = LinExpr::var(format!("len({})", lk));
                    if let Some(neg) = len_var.scale(-1) {
                        self.add_lin_ineq(LinIneq::le_zero(neg)); // -len(xs) <= 0  <=>  len(xs) >= 0
                    }
                }
            }
            ExprNode::Binary(l, _, r) | ExprNode::Comparison(l, _, r) | ExprNode::Logical(l, _, r) => {
                self.ensure_list_len_nonneg(l);
                self.ensure_list_len_nonneg(r);
            }
            ExprNode::UnaryNot(i) | ExprNode::UnaryNeg(i) | ExprNode::Old(i) => {
                self.ensure_list_len_nonneg(i);
            }
            _ => {}
        }
    }

    fn rename_var_in_lin_hyps(&mut self, old_name: &str, fresh_name: &str) {
        for ineq in &mut self.lin_hyps {
            if let Some(c) = ineq.expr.coeffs.remove(old_name) {
                let entry = ineq.expr.coeffs.entry(fresh_name.to_string()).or_insert(0);
                *entry = entry.saturating_add(c);
                if *entry == 0 {
                    ineq.expr.coeffs.remove(fresh_name);
                }
            }
        }
    }

    /// SSA linear update for `dst = rhs`: preserves pre-assignment facts on `dst` under a fresh
    /// SSA name `dst#k` so inductive loop preservation & strict `decreases` proofs work via Farkas!
    fn bind_ssa_assign(&mut self, dst: &str, rhs: &Expr) {
        self.ssa_counter += 1;
        let fresh = format!("{}#{}", dst, self.ssa_counter);

        // Rewrite `dst` -> `fresh` in `rhs` BEFORE renaming `lin_hyps`
        let mut rename_map = HashMap::new();
        rename_map.insert(dst.to_string(), Expr::new(ExprNode::Identifier(fresh.clone())));
        let rhs_renamed = substitute_expr_map(rhs, &rename_map);

        self.rename_var_in_lin_hyps(dst, &fresh);
        self.ensure_list_len_nonneg(&rhs_renamed);

        // 1. Exact affine assignment: `dst == rhs_renamed`
        if let Some(lin_rhs) = LinExpr::from_expr(&rhs_renamed) {
            let dst_e = LinExpr::var(dst);
            if let Some(d1) = dst_e.sub(&lin_rhs) {
                self.add_lin_ineq(LinIneq::le_zero(d1.clone())); // dst <= rhs
                if let Some(d2) = d1.scale(-1) {
                    self.add_lin_ineq(LinIneq::le_zero(d2)); // rhs <= dst
                }
            }
        } else {
            // 2. Integer division by positive constant `k`:
            //    `dst = num / k`  OR  `dst = base + (num / k)`  (e.g. binary search `lo + (hi - lo) / 2`)
            let div_parts: Option<(LinExpr, &Expr, i64)> = match &rhs_renamed.node {
                ExprNode::Binary(num, Op::Div, den) => {
                    if let ExprNode::Integer(k) = den.node {
                        if k > 0 { Some((LinExpr::constant(0), num, k)) } else { None }
                    } else { None }
                }
                ExprNode::Binary(base, Op::Add, rdiv) => {
                    if let (Some(bl), ExprNode::Binary(num, Op::Div, den)) = (LinExpr::from_expr(base), &rdiv.node) {
                        if let ExprNode::Integer(k) = den.node {
                            if k > 0 { Some((bl, num, k)) } else { None }
                        } else { None }
                    } else { None }
                }
                _ => None,
            };
            if let Some((base_lin, num_expr, k)) = div_parts {
                if let Some(num_lin) = LinExpr::from_expr(num_expr) {
                    // Check if `num >= 0` holds in current `lin_hyps` (after SSA rename!)
                    let num_ge0 = num_lin.scale(-1).map(LinIneq::le_zero);
                    let proven_nonneg = num_ge0
                        .as_ref()
                        .and_then(|g| crate::proof_kernel::prove_lin_ineq(&self.lin_hyps, g))
                        .is_some();
                    if proven_nonneg {
                        // Exact truncating division bounds for num >= 0, k > 0:
                        //   k * (dst - base) <= num   AND   num - (k - 1) <= k * (dst - base)
                        if let Some(q) = LinExpr::var(dst).sub(&base_lin).and_then(|d| d.scale(k)) {
                            if let Some(upper) = q.sub(&num_lin) {
                                self.add_lin_ineq(LinIneq::le_zero(upper));
                            }
                            if let Some(lower) = num_lin
                                .sub(&LinExpr::constant(k - 1))
                                .and_then(|lhs| lhs.sub(&q))
                            {
                                self.add_lin_ineq(LinIneq::le_zero(lower));
                            }
                        }
                    }
                }
            }
        }

        // 3. List literal exact length in `lin_hyps`
        let lit_len = match &rhs.node {
            ExprNode::ListLiteral(items) => Some(items.len() as i64),
            ExprNode::Call(fname, args) if fname == "create_list" && args.is_empty() => Some(0),
            _ => None,
        };
        if let Some(n) = lit_len {
            let lkey = format!("len({})", dst);
            let lv = LinExpr::var(lkey);
            if let Some(d1) = lv.sub(&LinExpr::constant(n)) {
                self.add_lin_ineq(LinIneq::le_zero(d1.clone()));
                if let Some(d2) = d1.scale(-1) {
                    self.add_lin_ineq(LinIneq::le_zero(d2));
                }
            }
        }
        if let ExprNode::ListLiteral(items) = &rhs.node {
            if !items.is_empty() {
                let mut lo_all: Option<i64> = None;
                let mut hi_all: Option<i64> = None;
                let mut all_have_lo = true;
                let mut all_have_hi = true;
                for it in items {
                    let iv = self.eval_interval(it);
                    if let Some(m) = iv.min {
                        lo_all = Some(lo_all.map_or(m, |cur| cur.min(m)));
                    } else {
                        all_have_lo = false;
                    }
                    if let Some(m) = iv.max {
                        hi_all = Some(hi_all.map_or(m, |cur| cur.max(m)));
                    } else {
                        all_have_hi = false;
                    }
                }
                let qv = "__lit_el".to_string();
                let dom = QuantDomain::List(Box::new(Expr::new(ExprNode::Identifier(dst.to_string()))));
                if all_have_lo {
                    if let Some(lo) = lo_all {
                        self.quant_facts.push((
                            qv.clone(),
                            dom.clone(),
                            Expr::new(ExprNode::Comparison(
                                Box::new(Expr::new(ExprNode::Identifier(qv.clone()))),
                                CompOp::GreaterEqual,
                                Box::new(Expr::new(ExprNode::Integer(lo))),
                            )),
                        ));
                    }
                }
                if all_have_hi {
                    if let Some(hi) = hi_all {
                        self.quant_facts.push((
                            qv.clone(),
                            dom,
                            Expr::new(ExprNode::Comparison(
                                Box::new(Expr::new(ExprNode::Identifier(qv))),
                                CompOp::LessEqual,
                                Box::new(Expr::new(ExprNode::Integer(hi))),
                            )),
                        ));
                    }
                }
            }
        }

        // 4. Quantifier instantiation when reading from a quantified list: `dst = get_list(xs, idx)`
        if let ExprNode::Call(fname, args) = &rhs_renamed.node {
            if fname == "get_list" && args.len() == 2 {
                if let Some(list_key) = Self::key_of(&args[0]) {
                    let qfacts = self.quant_facts.clone();
                    for (qv, qdom, qbody) in qfacts {
                        match qdom {
                            QuantDomain::List(ref qxs) if Self::key_of(qxs).as_deref() == Some(list_key.as_str()) => {
                                // Check `0 <= idx < len(xs)`
                                if self.is_index_in_bounds(&args[0], &args[1]) {
                                    let mut mp = HashMap::new();
                                    mp.insert(qv, Expr::new(ExprNode::Identifier(dst.to_string())));
                                    let inst = substitute_expr_map(&qbody, &mp);
                                    self.assume(&inst);
                                }
                            }
                            QuantDomain::Range(ref lo, ref hi) => {
                                // If `lo <= idx < hi`, instantiate `qbody[qv := idx]` and substitute `get_list(xs, idx) -> dst`
                                let lo_ok = Expr::new(ExprNode::Comparison(
                                    Box::new((**lo).clone()),
                                    CompOp::LessEqual,
                                    Box::new(args[1].clone()),
                                ));
                                let hi_ok = Expr::new(ExprNode::Comparison(
                                    Box::new(args[1].clone()),
                                    CompOp::LessThan,
                                    Box::new((**hi).clone()),
                                ));
                                if matches!(self.check(&lo_ok), ProofStatus::Proven)
                                    && matches!(self.check(&hi_ok), ProofStatus::Proven)
                                {
                                    let mut mp = HashMap::new();
                                    mp.insert(qv, args[1].clone());
                                    let inst = substitute_expr_map(&qbody, &mp);
                                    let replaced = replace_subexpr(&inst, &rhs_renamed, &Expr::new(ExprNode::Identifier(dst.to_string())));
                                    self.assume(&replaced);
                                }
                            }
                            _ => {}
                        }
                    }
                }
            }
        }
    }

    fn invalidate_key(&mut self, key: &str) {
        self.intervals.remove(key);
        self.float_intervals.remove(key);
        self.structural_subterms.remove(key);
        self.expr_defs.remove(key);
        let prefix = format!("{}.", key);
        self.intervals.retain(|k, _| k != key && !k.starts_with(&prefix));
        self.float_intervals.retain(|k, _| k != key && !k.starts_with(&prefix));
        self.relations.retain(|(l, _, r)| {
            l != key && r != key && !l.starts_with(&prefix) && !r.starts_with(&prefix)
        });
        let len_key = format!("len({})", key);
        self.lin_hyps.retain(|ineq| {
            !ineq.expr.coeffs.keys().any(|k| k == key || k == &len_key || k.starts_with(&prefix))
        });
        self.raw_hyps.retain(|e| !expr_mentions_ident(e, key));
        self.quant_facts.retain(|(qv, dom, body)| {
            if qv == key {
                return true;
            }
            let dom_uses = match dom {
                QuantDomain::Range(lo, hi) => expr_mentions_ident(lo, key) || expr_mentions_ident(hi, key),
                QuantDomain::List(xs) => expr_mentions_ident(xs, key),
            };
            !dom_uses && !expr_mentions_ident(body, key)
        });
    }

    /// Lightweight invalidate used during `Set` when `bind_ssa_assign` already preserved `lin_hyps`.
    fn invalidate_key_keep_lin(&mut self, key: &str) {
        self.intervals.remove(key);
        self.float_intervals.remove(key);
        self.expr_defs.remove(key);
        let prefix = format!("{}.", key);
        self.intervals.retain(|k, _| k != key && !k.starts_with(&prefix));
        self.float_intervals.retain(|k, _| k != key && !k.starts_with(&prefix));
        self.relations.retain(|(l, _, r)| {
            l != key && r != key && !l.starts_with(&prefix) && !r.starts_with(&prefix)
        });
        self.raw_hyps.retain(|e| !expr_mentions_ident(e, key));
    }

    fn assume(&mut self, cond: &Expr) {
        self.ensure_list_len_nonneg(cond);
        let mut extracted = Vec::new();
        extract_lin_ineqs(cond, &mut extracted);
        for ineq in extracted {
            self.add_lin_ineq(ineq);
        }
        if self.raw_hyps.len() < 48 {
            self.raw_hyps.push(cond.clone());
        }
        if let ExprNode::ForAll { var, domain, body } = &cond.node {
            self.quant_facts.push((var.clone(), domain.clone(), (**body).clone()));
            return;
        }
        match &cond.node {
            ExprNode::Logical(l, LogicalOp::And, r) => {
                self.assume(l);
                self.assume(r);
            }
            ExprNode::UnaryNot(inner) => {
                if let Some(neg) = negate_expr(inner) {
                    self.assume(&neg);
                }
            }
            ExprNode::Comparison(l, op, r) => {
                // Float-interval assumption (for IEEE-754 finite/bounded reasoning)
                self.assume_float_comp(l, *op, r);
                let lv = self.eval_interval(l);
                let rv = self.eval_interval(r);
                if let Some(lk) = Self::key_of(l) {
                    let entry = self.intervals.entry(lk.clone()).or_default();
                    match op {
                        CompOp::GreaterThan => {
                            if let Some(rmin) = rv.min {
                                if let Some(lo) = rmin.checked_add(1) { entry.tighten_min(lo); }
                            }
                        }
                        CompOp::GreaterEqual => {
                            if let Some(rmin) = rv.min { entry.tighten_min(rmin); }
                        }
                        CompOp::LessThan => {
                            if let Some(rmax) = rv.max {
                                if let Some(hi) = rmax.checked_sub(1) { entry.tighten_max(hi); }
                            }
                        }
                        CompOp::LessEqual => {
                            if let Some(rmax) = rv.max { entry.tighten_max(rmax); }
                        }
                        CompOp::Equals => {
                            if let Some(rmin) = rv.min { entry.tighten_min(rmin); }
                            if let Some(rmax) = rv.max { entry.tighten_max(rmax); }
                            if rv.is_definitely_nonzero() { entry.non_zero = true; }
                        }
                        CompOp::NotEquals => {
                            if rv.is_definitely_zero() {
                                entry.non_zero = true;
                                if entry.min == Some(0) {
                                    entry.tighten_min(1);
                                }
                                if entry.max == Some(0) {
                                    entry.tighten_max(-1);
                                }
                            }
                        }
                    }
                    // Mirror into list_lens if lk is `len(xs)`
                    if lk.starts_with("len(") && lk.ends_with(')') {
                        let inner_list = lk[4..lk.len() - 1].to_string();
                        if let Some(&iv) = self.intervals.get(&lk) {
                            self.list_lens.insert(inner_list, iv);
                        }
                    }
                }
                if let Some(rk) = Self::key_of(r) {
                    let flipped = flip_comp(*op);
                    let entry = self.intervals.entry(rk.clone()).or_default();
                    match flipped {
                        CompOp::GreaterThan => {
                            if let Some(lmin) = lv.min {
                                if let Some(lo) = lmin.checked_add(1) { entry.tighten_min(lo); }
                            }
                        }
                        CompOp::GreaterEqual => {
                            if let Some(lmin) = lv.min { entry.tighten_min(lmin); }
                        }
                        CompOp::LessThan => {
                            if let Some(lmax) = lv.max {
                                if let Some(hi) = lmax.checked_sub(1) { entry.tighten_max(hi); }
                            }
                        }
                        CompOp::LessEqual => {
                            if let Some(lmax) = lv.max { entry.tighten_max(lmax); }
                        }
                        CompOp::Equals => {
                            if let Some(lmin) = lv.min { entry.tighten_min(lmin); }
                            if let Some(lmax) = lv.max { entry.tighten_max(lmax); }
                            if lv.is_definitely_nonzero() { entry.non_zero = true; }
                        }
                        CompOp::NotEquals => {
                            if lv.is_definitely_zero() {
                                entry.non_zero = true;
                                if entry.min == Some(0) { entry.tighten_min(1); }
                                if entry.max == Some(0) { entry.tighten_max(-1); }
                            }
                        }
                    }
                    if rk.starts_with("len(") && rk.ends_with(')') {
                        let inner_list = rk[4..rk.len() - 1].to_string();
                        if let Some(&iv) = self.intervals.get(&rk) {
                            self.list_lens.insert(inner_list, iv);
                        }
                    }
                }
                if let (Some(lk), Some(rk)) = (Self::key_of(l), Self::key_of(r)) {
                    let op_s = comp_str(*op);
                    self.relations.insert((lk.clone(), op_s, rk.clone()));
                    let flip_s = comp_str(flip_comp(*op));
                    self.relations.insert((rk, flip_s, lk));
                }
            }
            _ => {}
        }
    }

    fn check(&self, cond: &Expr) -> ProofStatus {
        self.check_with_proof(cond, SmtMode::Off).0
    }

    fn check_with_proof(&self, cond: &Expr, smt_mode: SmtMode) -> (ProofStatus, Option<ProofTerm>, Option<SmtQueryRecord>) {
        match &cond.node {
            ExprNode::BoolLiteral(true) => (ProofStatus::Proven, Some(ProofTerm::TrivialTrue), None),
            ExprNode::BoolLiteral(false) => {
                (ProofStatus::Violated("condition is always false".to_string()), None, None)
            }
            ExprNode::Integer(n) => {
                if *n != 0 {
                    (ProofStatus::Proven, Some(ProofTerm::TrivialTrue), None)
                } else {
                    (ProofStatus::Violated("condition is 0 (false)".to_string()), None, None)
                }
            }
            ExprNode::Logical(l, LogicalOp::And, r) => {
                let (s1, p1, q1) = self.check_with_proof(l, smt_mode);
                let (s2, p2, q2) = self.check_with_proof(r, smt_mode);
                match (s1, s2) {
                    (ProofStatus::Violated(m), _) | (_, ProofStatus::Violated(m)) => {
                        (ProofStatus::Violated(m), None, q1.or(q2))
                    }
                    (ProofStatus::Proven, ProofStatus::Proven) => {
                        let pf = match (p1, p2) {
                            (Some(a), Some(b)) => Some(ProofTerm::AndIntro(Box::new(a), Box::new(b))),
                            _ => Some(ProofTerm::TrivialTrue),
                        };
                        (ProofStatus::Proven, pf, q1.or(q2))
                    }
                    (ProofStatus::Unproven(m), _) | (_, ProofStatus::Unproven(m)) => {
                        (ProofStatus::Unproven(m), None, q1.or(q2))
                    }
                }
            }
            ExprNode::Logical(l, LogicalOp::Or, r) => {
                let (s1, p1, q1) = self.check_with_proof(l, smt_mode);
                if matches!(s1, ProofStatus::Proven) {
                    return (
                        ProofStatus::Proven,
                        Some(ProofTerm::OrIntroL(Box::new(p1.unwrap_or(ProofTerm::TrivialTrue)))),
                        q1,
                    );
                }
                let (s2, p2, q2) = self.check_with_proof(r, smt_mode);
                if matches!(s2, ProofStatus::Proven) {
                    return (
                        ProofStatus::Proven,
                        Some(ProofTerm::OrIntroR(Box::new(p2.unwrap_or(ProofTerm::TrivialTrue)))),
                        q2,
                    );
                }
                match (s1, s2) {
                    (ProofStatus::Violated(m1), ProofStatus::Violated(m2)) => (
                        ProofStatus::Violated(format!("both sides false ({}; {})", m1, m2)),
                        None,
                        q1.or(q2),
                    ),
                    (ProofStatus::Unproven(m), _) | (_, ProofStatus::Unproven(m)) => {
                        (ProofStatus::Unproven(m), None, q1.or(q2))
                    }
                    _ => unreachable!(),
                }
            }
            ExprNode::UnaryNot(inner) => {
                if let Some(neg) = negate_expr(inner) {
                    self.check_with_proof(&neg, smt_mode)
                } else {
                    match self.check_with_proof(inner, smt_mode) {
                        (ProofStatus::Proven, _, q) => (
                            ProofStatus::Violated(format!("negation of proven truth '{}'", fmt_expr(inner))),
                            None,
                            q,
                        ),
                        (ProofStatus::Violated(_), _, q) => (ProofStatus::Proven, Some(ProofTerm::TrivialTrue), q),
                        (ProofStatus::Unproven(m), _, q) => (ProofStatus::Unproven(m), None, q),
                    }
                }
            }
            ExprNode::ForAll { var, domain, body } => {
                // 1. Subsumption check against assumed universal quantifiers
                for (qv, qdom, qbody) in &self.quant_facts {
                    let mut mp = HashMap::new();
                    mp.insert(qv.clone(), Expr::new(ExprNode::Identifier(var.clone())));
                    let qbody_renamed = substitute_expr_map(qbody, &mp);
                    if expr_alpha_eq(&qbody_renamed, body) {
                        let dom_ok = match (qdom, domain) {
                            (QuantDomain::List(qxs), QuantDomain::List(xs)) => expr_alpha_eq(qxs, xs),
                            (QuantDomain::Range(qlo, qhi), QuantDomain::Range(lo, hi)) => {
                                let c1 = Expr::new(ExprNode::Comparison(Box::new((**qlo).clone()), CompOp::LessEqual, Box::new((**lo).clone())));
                                let c2 = Expr::new(ExprNode::Comparison(Box::new((**hi).clone()), CompOp::LessEqual, Box::new((**qhi).clone())));
                                matches!(self.check(&c1), ProofStatus::Proven) && matches!(self.check(&c2), ProofStatus::Proven)
                            }
                            _ => false,
                        };
                        if dom_ok {
                            return (
                                ProofStatus::Proven,
                                Some(ProofTerm::ForAllIntro {
                                    var: var.clone(),
                                    body_proof: Box::new(ProofTerm::Hyp(0)),
                                }),
                                None,
                            );
                        }
                    }
                }
                // 2. Skolem introduction: assume fresh `var` in domain, prove `body`
                let mut sub = self.clone();
                sub.invalidate_key(var);
                match domain {
                    QuantDomain::Range(lo, hi) => {
                        let v_expr = Expr::new(ExprNode::Identifier(var.clone()));
                        sub.assume(&Expr::new(ExprNode::Comparison(
                            Box::new((**lo).clone()),
                            CompOp::LessEqual,
                            Box::new(v_expr.clone()),
                        )));
                        sub.assume(&Expr::new(ExprNode::Comparison(
                            Box::new(v_expr),
                            CompOp::LessThan,
                            Box::new((**hi).clone()),
                        )));
                    }
                    QuantDomain::List(xs) => {
                        // Also instantiate any `forall qv in xs: P(qv)` onto `var`
                        if let Some(lk) = Self::key_of(xs) {
                            let qfacts = sub.quant_facts.clone();
                            for (qv, qdom, qbody) in qfacts {
                                if let QuantDomain::List(ref qxs) = qdom {
                                    if Self::key_of(qxs).as_deref() == Some(lk.as_str()) {
                                        let mut mp = HashMap::new();
                                        mp.insert(qv, Expr::new(ExprNode::Identifier(var.clone())));
                                        sub.assume(&substitute_expr_map(&qbody, &mp));
                                    }
                                }
                            }
                        }
                    }
                }
                let (bst, bpf, bq) = sub.check_with_proof(body, smt_mode);
                match bst {
                    ProofStatus::Proven => (
                        ProofStatus::Proven,
                        Some(ProofTerm::ForAllIntro {
                            var: var.clone(),
                            body_proof: Box::new(bpf.unwrap_or(ProofTerm::TrivialTrue)),
                        }),
                        bq,
                    ),
                    ProofStatus::Violated(why) => (ProofStatus::Violated(why), None, bq),
                    ProofStatus::Unproven(why) => (ProofStatus::Unproven(why), None, bq),
                }
            }
            ExprNode::Exists { var, domain, body } => {
                // Witness search over concrete bounds (lo, lo+1, hi-1) and in-scope identifiers
                let mut candidates: Vec<Expr> = Vec::new();
                if let QuantDomain::Range(lo, hi) = domain {
                    candidates.push((**lo).clone());
                    candidates.push(Expr::new(ExprNode::Binary(
                        Box::new((**lo).clone()),
                        Op::Add,
                        Box::new(Expr::new(ExprNode::Integer(1))),
                    )));
                    candidates.push(Expr::new(ExprNode::Binary(
                        Box::new((**hi).clone()),
                        Op::Sub,
                        Box::new(Expr::new(ExprNode::Integer(1))),
                    )));
                }
                for k in self.intervals.keys() {
                    if !k.contains('(') && !k.contains('.') && !k.contains('#') {
                        candidates.push(Expr::new(ExprNode::Identifier(k.clone())));
                    }
                }
                for cand in candidates {
                    let dom_ok = match domain {
                        QuantDomain::Range(lo, hi) => {
                            let c1 = Expr::new(ExprNode::Comparison(Box::new((**lo).clone()), CompOp::LessEqual, Box::new(cand.clone())));
                            let c2 = Expr::new(ExprNode::Comparison(Box::new(cand.clone()), CompOp::LessThan, Box::new((**hi).clone())));
                            matches!(self.check(&c1), ProofStatus::Proven) && matches!(self.check(&c2), ProofStatus::Proven)
                        }
                        QuantDomain::List(_) => false,
                    };
                    if dom_ok {
                        let mut mp = HashMap::new();
                        mp.insert(var.clone(), cand);
                        let inst = substitute_expr_map(body, &mp);
                        let (st, pf, q) = self.check_with_proof(&inst, smt_mode);
                        if matches!(st, ProofStatus::Proven) {
                            return (ProofStatus::Proven, pf.or(Some(ProofTerm::TrivialTrue)), q);
                        }
                    }
                }
                if smt_mode != SmtMode::Off {
                    let (outcome, built) = query_smt(smt_mode, &self.raw_hyps, cond);
                    let rec = built.map(|(smt2, sha256)| SmtQueryRecord {
                        fn_name: String::new(),
                        obligation: fmt_expr(cond),
                        smt2,
                        sha256,
                        outcome: format!("{:?}", outcome),
                    });
                    match outcome {
                        SmtOutcome::Proven { solver, query_sha256 } => {
                            return (ProofStatus::Proven, Some(ProofTerm::SmtOracle { solver, query_sha256 }), rec);
                        }
                        SmtOutcome::Counterexample { solver, model } => {
                            return (ProofStatus::Violated(format!("SMT ({}) counterexample: {}", solver, model)), None, rec);
                        }
                        SmtOutcome::Unknown => return (ProofStatus::Unproven(format!("cannot statically prove '{}'", fmt_expr(cond))), None, rec),
                    }
                }
                (ProofStatus::Unproven(format!("cannot find witness for '{}'", fmt_expr(cond))), None, None)
            }
            ExprNode::Comparison(l, op, r) => {
                // Build combined linear hypotheses = path lin_hyps + interval bounds + instantiated quantifiers
                let mut all_hyps = self.lin_hyps.clone();
                // Mirror interval facts into linear inequalities so interval-only facts combine with LIA!
                for (k, iv) in &self.intervals {
                    if k.contains('#') {
                        continue;
                    }
                    if let Some(lo) = iv.min {
                        // k >= lo  <=>  -k + lo <= 0
                        if let Some(ineq_e) = LinExpr::var(k).scale(-1).and_then(|v| v.add(&LinExpr::constant(lo))) {
                            let iq = LinIneq::le_zero(ineq_e);
                            if !all_hyps.contains(&iq) && all_hyps.len() < 96 {
                                all_hyps.push(iq);
                            }
                        }
                    }
                    if let Some(hi) = iv.max {
                        // k <= hi  <=>  k - hi <= 0
                        if let Some(ineq_e) = LinExpr::var(k).sub(&LinExpr::constant(hi)) {
                            let iq = LinIneq::le_zero(ineq_e);
                            if !all_hyps.contains(&iq) && all_hyps.len() < 96 {
                                all_hyps.push(iq);
                            }
                        }
                    }
                }
                // Ensure non-negative length for any `length_list(x)` in goal
                for side in [l.as_ref(), r.as_ref()] {
                    if let ExprNode::Call(fnm, args) = &side.node {
                        if matches!(fnm.as_str(), "length_list" | "ep_len") && args.len() == 1 {
                            if let Some(lk) = Self::key_of(&args[0]) {
                                if let Some(neg) = LinExpr::var(format!("len({})", lk)).scale(-1) {
                                    let iq = LinIneq::le_zero(neg);
                                    if !all_hyps.contains(&iq) {
                                        all_hyps.push(iq);
                                    }
                                }
                            }
                        }
                    }
                }
                // Instantiate universal quantifiers over `get_list(xs, idx)` terms appearing in goal
                self.instantiate_quantifiers_for_expr(cond, &mut all_hyps);

                // 1. Try ErnosTT ProofKernel LIA prover (Fourier-Motzkin + Farkas + GCD cuts)!
                if let Some(pf) = prove_comparison(&all_hyps, l, *op, r) {
                    return (ProofStatus::Proven, Some(pf), None);
                }

                // 2. Try fast interval/symbolic checker (handles `old(...)`, `!= 0`, non-linear `a / b >= 0`)
                let fast = self.check_comp(l, *op, r);
                if matches!(fast, ProofStatus::Proven | ProofStatus::Violated(_)) {
                    let pf = if matches!(fast, ProofStatus::Proven) {
                        Some(ProofTerm::TrivialTrue)
                    } else {
                        None
                    };
                    return (fast, pf, None);
                }

                // 2b. Try ErnosTT Non-Linear Integer Arithmetic (NIA) proof rules
                //     (`e*e >= 0`, `e*e > 0`, sum-of-squares, product sign & monotonicity)!
                if let Some(nia_pf) = self.try_prove_nonlinear(l, *op, r, smt_mode) {
                    return (ProofStatus::Proven, Some(nia_pf), None);
                }

                // 2c. Try IEEE-754 finite floating-point interval decision!
                if let Some((fst, fpf)) = self.check_float_comp(l, *op, r) {
                    return (fst, fpf, None);
                }

                // 3. Try ProofKernel LIA refutation (catches multi-variable linear contradictions!)
                if let Some(_refute_pf) = refute_comparison(&all_hyps, l, *op, r) {
                    return (
                        ProofStatus::Violated(format!(
                            "linear arithmetic contradiction: '{}' is impossible under current constraints",
                            fmt_expr(cond)
                        )),
                        None,
                        None,
                    );
                }

                // 4. Optional SMT-LIB2 bridge (handles non-linear arithmetic, deep quantifiers, etc.)
                if smt_mode != SmtMode::Off {
                    let (outcome, built) = query_smt(smt_mode, &self.raw_hyps, cond);
                    let rec = built.map(|(smt2, sha256)| SmtQueryRecord {
                        fn_name: String::new(),
                        obligation: fmt_expr(cond),
                        smt2,
                        sha256,
                        outcome: format!("{:?}", outcome),
                    });
                    match outcome {
                        SmtOutcome::Proven { solver, query_sha256 } => {
                            return (ProofStatus::Proven, Some(ProofTerm::SmtOracle { solver, query_sha256 }), rec);
                        }
                        SmtOutcome::Counterexample { solver, model } => {
                            return (ProofStatus::Violated(format!("SMT ({}) counterexample: {}", solver, model)), None, rec);
                        }
                        SmtOutcome::Unknown => return (fast, None, rec),
                    }
                }

                (fast, None, None)
            }
            _ => (ProofStatus::Unproven(format!("cannot statically decide '{}'", fmt_expr(cond))), None, None),
        }
    }

    fn instantiate_quantifiers_for_expr(&self, goal: &Expr, hyps_out: &mut Vec<LinIneq>) {
        if self.quant_facts.is_empty() {
            return;
        }
        let mut get_calls: Vec<(Expr, Expr)> = Vec::new();
        collect_get_list_calls(goal, &mut get_calls);
        for (xs_expr, idx_expr) in &get_calls {
            let Some(list_key) = Self::key_of(xs_expr) else { continue; };
            for (qv, qdom, qbody) in &self.quant_facts {
                match qdom {
                    QuantDomain::Range(lo, hi) => {
                        let lo_ok = prove_comparison(hyps_out, lo, CompOp::LessEqual, idx_expr).is_some();
                        let hi_ok = prove_comparison(hyps_out, idx_expr, CompOp::LessThan, hi).is_some();
                        if lo_ok && hi_ok {
                            let mut mp = HashMap::new();
                            mp.insert(qv.clone(), idx_expr.clone());
                            let inst = substitute_expr_map(qbody, &mp);
                            extract_lin_ineqs(&inst, hyps_out);
                        }
                    }
                    QuantDomain::List(qxs) => {
                        if Self::key_of(qxs).as_deref() == Some(list_key.as_str()) {
                            let zero = Expr::new(ExprNode::Integer(0));
                            let len_call = Expr::new(ExprNode::Call("length_list".into(), vec![xs_expr.clone()]));
                            let lo_ok = prove_comparison(hyps_out, &zero, CompOp::LessEqual, idx_expr).is_some();
                            let hi_ok = prove_comparison(hyps_out, idx_expr, CompOp::LessThan, &len_call).is_some();
                            if lo_ok && hi_ok {
                                let get_call = Expr::new(ExprNode::Call(
                                    "get_list".into(),
                                    vec![xs_expr.clone(), idx_expr.clone()],
                                ));
                                let mut mp = HashMap::new();
                                mp.insert(qv.clone(), get_call);
                                let inst = substitute_expr_map(qbody, &mp);
                                extract_lin_ineqs(&inst, hyps_out);
                            }
                        }
                    }
                }
            }
        }
    }

    fn check_comp(&self, l: &Expr, op: CompOp, r: &Expr) -> ProofStatus {
        // 1. Symbolic structural / alias equality (handles `result == old(bal) - amt`)
        let l_exp = self.expand_expr(l, 4);
        let r_exp = self.expand_expr(r, 4);
        if expr_alpha_eq(&l_exp, &r_exp) {
            return match op {
                CompOp::Equals | CompOp::LessEqual | CompOp::GreaterEqual => ProofStatus::Proven,
                CompOp::NotEquals | CompOp::LessThan | CompOp::GreaterThan => {
                    ProofStatus::Violated(format!("'{}' is trivially false (identical sides)", fmt_expr(l)))
                }
            };
        }
        // Check simple linear offset equality/inequality: `X - c <= X` when `c >= 0`, etc.
        if let Some(status) = self.check_linear_relation(&l_exp, op, &r_exp) {
            return status;
        }

        // 2. Direct symbolic relational table lookup
        if let (Some(lk), Some(rk)) = (Self::key_of(l), Self::key_of(r)) {
            if let Some(st) = self.check_symbolic_rel(&lk, op, &rk) {
                return st;
            }
        }
        if let (Some(lk), Some(rk)) = (Self::key_of(&l_exp), Self::key_of(&r_exp)) {
            if let Some(st) = self.check_symbolic_rel(&lk, op, &rk) {
                return st;
            }
        }

        // 3. Interval arithmetic decision (intersect direct + expanded intervals so
        //    opaque callee postconditions bound onto variables are never lost)
        let a = Interval::meet(self.eval_interval(l), self.eval_interval(&l_exp));
        let b = Interval::meet(self.eval_interval(r), self.eval_interval(&r_exp));
        match op {
            CompOp::LessThan => {
                if let (Some(amax), Some(bmin)) = (a.max, b.min) {
                    if amax < bmin { return ProofStatus::Proven; }
                }
                if let (Some(amin), Some(bmax)) = (a.min, b.max) {
                    if amin >= bmax {
                        return ProofStatus::Violated(format!(
                            "interval contradiction: {} >= {} while {} <= {}",
                            fmt_expr(l), amin, fmt_expr(r), bmax
                        ));
                    }
                }
            }
            CompOp::LessEqual => {
                if let (Some(amax), Some(bmin)) = (a.max, b.min) {
                    if amax <= bmin { return ProofStatus::Proven; }
                }
                if let (Some(amin), Some(bmax)) = (a.min, b.max) {
                    if amin > bmax {
                        return ProofStatus::Violated(format!(
                            "interval contradiction: {} >= {} while {} <= {}",
                            fmt_expr(l), amin, fmt_expr(r), bmax
                        ));
                    }
                }
            }
            CompOp::GreaterThan => return self.check_comp(r, CompOp::LessThan, l),
            CompOp::GreaterEqual => return self.check_comp(r, CompOp::LessEqual, l),
            CompOp::Equals => {
                if let (Some(a0), Some(a1), Some(b0), Some(b1)) = (a.min, a.max, b.min, b.max) {
                    if a0 == a1 && b0 == b1 && a0 == b0 {
                        return ProofStatus::Proven;
                    }
                }
                if let (Some(amax), Some(bmin)) = (a.max, b.min) {
                    if amax < bmin {
                        return ProofStatus::Violated(format!(
                            "{} <= {} cannot equal {} >= {}",
                            fmt_expr(l), amax, fmt_expr(r), bmin
                        ));
                    }
                }
                if let (Some(amin), Some(bmax)) = (a.min, b.max) {
                    if amin > bmax {
                        return ProofStatus::Violated(format!(
                            "{} >= {} cannot equal {} <= {}",
                            fmt_expr(l), amin, fmt_expr(r), bmax
                        ));
                    }
                }
                if (a.is_definitely_nonzero() && b.is_definitely_zero())
                    || (b.is_definitely_nonzero() && a.is_definitely_zero())
                {
                    return ProofStatus::Violated(format!("non-zero value cannot equal 0"));
                }
            }
            CompOp::NotEquals => {
                if (a.is_definitely_nonzero() && b.is_definitely_zero())
                    || (b.is_definitely_nonzero() && a.is_definitely_zero())
                {
                    return ProofStatus::Proven;
                }
                if let (Some(amax), Some(bmin)) = (a.max, b.min) {
                    if amax < bmin { return ProofStatus::Proven; }
                }
                if let (Some(amin), Some(bmax)) = (a.min, b.max) {
                    if amin > bmax { return ProofStatus::Proven; }
                }
                if let (Some(a0), Some(a1), Some(b0), Some(b1)) = (a.min, a.max, b.min, b.max) {
                    if a0 == a1 && b0 == b1 && a0 == b0 {
                        return ProofStatus::Violated(format!(
                            "both sides equal {}",
                            a0
                        ));
                    }
                }
            }
        }

        ProofStatus::Unproven(format!(
            "cannot prove {} {} {}",
            fmt_expr(l),
            comp_str(op),
            fmt_expr(r)
        ))
    }

    fn check_symbolic_rel(&self, lk: &str, op: CompOp, rk: &str) -> Option<ProofStatus> {
        let has = |o: &'static str| self.relations.contains(&(lk.to_string(), o, rk.to_string()));
        match op {
            CompOp::LessThan => {
                if has("<") { return Some(ProofStatus::Proven); }
                if has(">=") || has(">") || has("==") {
                    return Some(ProofStatus::Violated(format!("contradicts known relation between {} and {}", lk, rk)));
                }
            }
            CompOp::LessEqual => {
                if has("<=") || has("<") || has("==") { return Some(ProofStatus::Proven); }
                if has(">") {
                    return Some(ProofStatus::Violated(format!("contradicts known {} > {}", lk, rk)));
                }
            }
            CompOp::GreaterThan => {
                if has(">") { return Some(ProofStatus::Proven); }
                if has("<=") || has("<") || has("==") {
                    return Some(ProofStatus::Violated(format!("contradicts known relation between {} and {}", lk, rk)));
                }
            }
            CompOp::GreaterEqual => {
                if has(">=") || has(">") || has("==") { return Some(ProofStatus::Proven); }
                if has("<") {
                    return Some(ProofStatus::Violated(format!("contradicts known {} < {}", lk, rk)));
                }
            }
            CompOp::Equals => {
                if has("==") { return Some(ProofStatus::Proven); }
                if has("!=") || has("<") || has(">") {
                    return Some(ProofStatus::Violated(format!("contradicts known inequality between {} and {}", lk, rk)));
                }
            }
            CompOp::NotEquals => {
                if has("!=") || has("<") || has(">") { return Some(ProofStatus::Proven); }
                if has("==") {
                    return Some(ProofStatus::Violated(format!("contradicts known {} == {}", lk, rk)));
                }
            }
        }
        None
    }

    /// Check simple linear patterns like `x - y >= 0` when `y <= x`, or `x + c > x` when `c > 0`.
    fn check_linear_relation(&self, l: &Expr, op: CompOp, r: &Expr) -> Option<ProofStatus> {
        // Pattern A: `(a - b) >= 0` or `(a - b) > 0` when `b <= a` or `b < a`
        if let (ExprNode::Binary(a, Op::Sub, b), ExprNode::Integer(0)) = (&l.node, &r.node) {
            if let (Some(ak), Some(bk)) = (Self::key_of(a), Self::key_of(b)) {
                return self.check_symbolic_rel(&ak, op, &bk);
            }
        }
        // Pattern B: `(a + k)` vs `a`
        if let ExprNode::Binary(a, Op::Add, k) = &l.node {
            if expr_alpha_eq(a, r) {
                let kiv = self.eval_interval(k);
                match op {
                    CompOp::GreaterThan => {
                        if kiv.min.is_some_and(|m| m > 0) { return Some(ProofStatus::Proven); }
                        if kiv.max.is_some_and(|m| m <= 0) { return Some(ProofStatus::Violated("offset is <= 0".to_string())); }
                    }
                    CompOp::GreaterEqual => {
                        if kiv.min.is_some_and(|m| m >= 0) { return Some(ProofStatus::Proven); }
                        if kiv.max.is_some_and(|m| m < 0) { return Some(ProofStatus::Violated("offset is < 0".to_string())); }
                    }
                    CompOp::LessThan => {
                        if kiv.max.is_some_and(|m| m < 0) { return Some(ProofStatus::Proven); }
                        if kiv.min.is_some_and(|m| m >= 0) { return Some(ProofStatus::Violated("offset is >= 0".to_string())); }
                    }
                    CompOp::LessEqual => {
                        if kiv.max.is_some_and(|m| m <= 0) { return Some(ProofStatus::Proven); }
                        if kiv.min.is_some_and(|m| m > 0) { return Some(ProofStatus::Violated("offset is > 0".to_string())); }
                    }
                    CompOp::Equals => {
                        if kiv.is_definitely_zero() { return Some(ProofStatus::Proven); }
                        if kiv.is_definitely_nonzero() { return Some(ProofStatus::Violated("offset is non-zero".to_string())); }
                    }
                    CompOp::NotEquals => {
                        if kiv.is_definitely_nonzero() { return Some(ProofStatus::Proven); }
                        if kiv.is_definitely_zero() { return Some(ProofStatus::Violated("offset is 0".to_string())); }
                    }
                }
            }
        }
        // Pattern C: `(a - k)` vs `a`
        if let ExprNode::Binary(a, Op::Sub, k) = &l.node {
            if expr_alpha_eq(a, r) {
                let kiv = self.eval_interval(k);
                match op {
                    CompOp::LessThan => {
                        if kiv.min.is_some_and(|m| m > 0) { return Some(ProofStatus::Proven); }
                        if kiv.max.is_some_and(|m| m <= 0) { return Some(ProofStatus::Violated("subtracted value is <= 0".to_string())); }
                    }
                    CompOp::LessEqual => {
                        if kiv.min.is_some_and(|m| m >= 0) { return Some(ProofStatus::Proven); }
                        if kiv.max.is_some_and(|m| m < 0) { return Some(ProofStatus::Violated("subtracted value is < 0".to_string())); }
                    }
                    CompOp::GreaterThan => {
                        if kiv.max.is_some_and(|m| m < 0) { return Some(ProofStatus::Proven); }
                        if kiv.min.is_some_and(|m| m >= 0) { return Some(ProofStatus::Violated("subtracted value is >= 0".to_string())); }
                    }
                    CompOp::GreaterEqual => {
                        if kiv.max.is_some_and(|m| m <= 0) { return Some(ProofStatus::Proven); }
                        if kiv.min.is_some_and(|m| m > 0) { return Some(ProofStatus::Violated("subtracted value is > 0".to_string())); }
                    }
                    CompOp::Equals => {
                        if kiv.is_definitely_zero() { return Some(ProofStatus::Proven); }
                        if kiv.is_definitely_nonzero() { return Some(ProofStatus::Violated("subtracted value is non-zero".to_string())); }
                    }
                    CompOp::NotEquals => {
                        if kiv.is_definitely_nonzero() { return Some(ProofStatus::Proven); }
                        if kiv.is_definitely_zero() { return Some(ProofStatus::Violated("subtracted value is 0".to_string())); }
                    }
                }
            }
        }
        None
    }

    fn expand_expr(&self, expr: &Expr, depth: usize) -> Expr {
        if depth == 0 {
            return expr.clone();
        }
        match &expr.node {
            ExprNode::Identifier(n) => {
                if let Some(def) = self.expr_defs.get(n) {
                    return self.expand_expr(def, depth - 1);
                }
                expr.clone()
            }
            ExprNode::FieldAccess(_, _) => {
                if let Some(k) = Self::key_of(expr) {
                    if let Some(def) = self.expr_defs.get(&k) {
                        return self.expand_expr(def, depth - 1);
                    }
                }
                expr.clone()
            }
            ExprNode::Binary(l, op, r) => Expr::with_span(
                ExprNode::Binary(
                    Box::new(self.expand_expr(l, depth - 1)),
                    op.clone(),
                    Box::new(self.expand_expr(r, depth - 1)),
                ),
                expr.span,
            ),
            ExprNode::UnaryNeg(i) => Expr::with_span(
                ExprNode::UnaryNeg(Box::new(self.expand_expr(i, depth - 1))),
                expr.span,
            ),
            _ => expr.clone(),
        }
    }

    fn join(a: &Self, b: &Self) -> Self {
        if !a.reachable {
            return b.clone();
        }
        if !b.reachable {
            return a.clone();
        }
        let mut out = Self::default();
        for (k, &va) in &a.intervals {
            if let Some(&vb) = b.intervals.get(k) {
                out.intervals.insert(k.clone(), Interval::join(va, vb));
            }
        }
        for (k, &va) in &a.float_intervals {
            if let Some(&vb) = b.float_intervals.get(k) {
                out.float_intervals.insert(k.clone(), FloatInterval::join(va, vb));
            }
        }
        for (k, va) in &a.structural_subterms {
            if b.structural_subterms.get(k) == Some(va) {
                out.structural_subterms.insert(k.clone(), va.clone());
            }
        }
        for rel in &a.relations {
            if b.relations.contains(rel) {
                out.relations.insert(rel.clone());
            }
        }
        for (k, &va) in &a.list_lens {
            if let Some(&vb) = b.list_lens.get(k) {
                out.list_lens.insert(k.clone(), Interval::join(va, vb));
            }
        }
        for ineq in &a.lin_hyps {
            if b.lin_hyps.contains(ineq) {
                out.add_lin_ineq(ineq.clone());
            }
        }
        for q in &a.quant_facts {
            if b.quant_facts.contains(q) {
                out.quant_facts.push(q.clone());
            }
        }
        out.ssa_counter = a.ssa_counter.max(b.ssa_counter);
        out
    }

    /// Check whether `0 <= idx < len(list)` is statically guaranteed in this environment.
    fn is_index_in_bounds(&self, list_expr: &Expr, idx_expr: &Expr) -> bool {
        self.is_index_in_bounds_with_proof(list_expr, idx_expr).is_some()
    }

    fn is_index_in_bounds_with_proof(&self, list_expr: &Expr, idx_expr: &Expr) -> Option<ProofTerm> {
        let zero = Expr::new(ExprNode::Integer(0));
        let len_call = Expr::new(ExprNode::Call("length_list".to_string(), vec![list_expr.clone()]));
        let ge0 = Expr::new(ExprNode::Comparison(Box::new(idx_expr.clone()), CompOp::GreaterEqual, Box::new(zero)));
        let lt_len = Expr::new(ExprNode::Comparison(Box::new(idx_expr.clone()), CompOp::LessThan, Box::new(len_call)));
        let (s1, p1, _) = self.check_with_proof(&ge0, SmtMode::Off);
        if matches!(s1, ProofStatus::Proven) {
            let (s2, p2, _) = self.check_with_proof(&lt_len, SmtMode::Off);
            if matches!(s2, ProofStatus::Proven) {
                return Some(ProofTerm::AndIntro(
                    Box::new(p1.unwrap_or(ProofTerm::TrivialTrue)),
                    Box::new(p2.unwrap_or(ProofTerm::TrivialTrue)),
                ));
            }
        }
        let idx_iv = self.eval_interval(idx_expr);
        let non_neg = idx_iv.min.is_some_and(|m| m >= 0);
        if !non_neg {
            return None;
        }
        let list_key = Self::key_of(list_expr)?;
        let len_key = format!("len({})", list_key);
        if let Some(idx_key) = Self::key_of(idx_expr) {
            if self.relations.contains(&(idx_key.clone(), "<", len_key.clone()))
                || self.relations.contains(&(len_key.clone(), ">", idx_key))
            {
                return Some(ProofTerm::TrivialTrue);
            }
        }
        if let Some(imax) = idx_iv.max {
            let len_iv = self
                .list_lens
                .get(&list_key)
                .copied()
                .or_else(|| self.intervals.get(&len_key).copied());
            if let Some(liv) = len_iv {
                if liv.min.is_some_and(|lmin| imax < lmin) {
                    return Some(ProofTerm::TrivialTrue);
                }
            }
        }
        None
    }
}

fn flip_comp(op: CompOp) -> CompOp {
    match op {
        CompOp::LessThan => CompOp::GreaterThan,
        CompOp::GreaterThan => CompOp::LessThan,
        CompOp::LessEqual => CompOp::GreaterEqual,
        CompOp::GreaterEqual => CompOp::LessEqual,
        CompOp::Equals => CompOp::Equals,
        CompOp::NotEquals => CompOp::NotEquals,
    }
}

fn comp_str(op: CompOp) -> &'static str {
    match op {
        CompOp::LessThan => "<",
        CompOp::GreaterThan => ">",
        CompOp::LessEqual => "<=",
        CompOp::GreaterEqual => ">=",
        CompOp::Equals => "==",
        CompOp::NotEquals => "!=",
    }
}

fn negate_expr(expr: &Expr) -> Option<Expr> {
    match &expr.node {
        ExprNode::Comparison(l, op, r) => {
            let neg_op = match op {
                CompOp::LessThan => CompOp::GreaterEqual,
                CompOp::LessEqual => CompOp::GreaterThan,
                CompOp::GreaterThan => CompOp::LessEqual,
                CompOp::GreaterEqual => CompOp::LessThan,
                CompOp::Equals => CompOp::NotEquals,
                CompOp::NotEquals => CompOp::Equals,
            };
            Some(Expr::with_span(ExprNode::Comparison(l.clone(), neg_op, r.clone()), expr.span))
        }
        ExprNode::Logical(l, LogicalOp::And, r) => {
            Some(Expr::with_span(
                ExprNode::Logical(Box::new(negate_expr(l)?), LogicalOp::Or, Box::new(negate_expr(r)?)),
                expr.span,
            ))
        }
        ExprNode::Logical(l, LogicalOp::Or, r) => {
            Some(Expr::with_span(
                ExprNode::Logical(Box::new(negate_expr(l)?), LogicalOp::And, Box::new(negate_expr(r)?)),
                expr.span,
            ))
        }
        ExprNode::UnaryNot(inner) => Some((**inner).clone()),
        _ => None,
    }
}

fn expr_alpha_eq(a: &Expr, b: &Expr) -> bool {
    match (&a.node, &b.node) {
        (ExprNode::Integer(x), ExprNode::Integer(y)) => x == y,
        (ExprNode::BoolLiteral(x), ExprNode::BoolLiteral(y)) => x == y,
        (ExprNode::Identifier(x), ExprNode::Identifier(y)) => x == y,
        (ExprNode::FieldAccess(o1, f1), ExprNode::FieldAccess(o2, f2)) => f1 == f2 && expr_alpha_eq(o1, o2),
        (ExprNode::Old(x), ExprNode::Old(y)) => expr_alpha_eq(x, y),
        (ExprNode::UnaryNeg(x), ExprNode::UnaryNeg(y)) | (ExprNode::UnaryNot(x), ExprNode::UnaryNot(y)) => {
            expr_alpha_eq(x, y)
        }
        (ExprNode::Binary(l1, op1, r1), ExprNode::Binary(l2, op2, r2)) if op1 == op2 => {
            if expr_alpha_eq(l1, l2) && expr_alpha_eq(r1, r2) {
                true
            } else if matches!(op1, Op::Add | Op::Mul) {
                expr_alpha_eq(l1, r2) && expr_alpha_eq(r1, l2)
            } else {
                false
            }
        }
        (ExprNode::Call(f1, a1), ExprNode::Call(f2, a2)) if f1 == f2 && a1.len() == a2.len() => {
            a1.iter().zip(a2.iter()).all(|(x, y)| expr_alpha_eq(x, y))
        }
        _ => false,
    }
}

fn substitute_expr_map(expr: &Expr, mapping: &HashMap<String, Expr>) -> Expr {
    match &expr.node {
        ExprNode::Identifier(n) => {
            if let Some(rep) = mapping.get(n) {
                return rep.clone();
            }
            expr.clone()
        }
        ExprNode::Binary(l, op, r) => Expr::with_span(
            ExprNode::Binary(
                Box::new(substitute_expr_map(l, mapping)),
                op.clone(),
                Box::new(substitute_expr_map(r, mapping)),
            ),
            expr.span,
        ),
        ExprNode::Comparison(l, op, r) => Expr::with_span(
            ExprNode::Comparison(
                Box::new(substitute_expr_map(l, mapping)),
                *op,
                Box::new(substitute_expr_map(r, mapping)),
            ),
            expr.span,
        ),
        ExprNode::Logical(l, op, r) => Expr::with_span(
            ExprNode::Logical(
                Box::new(substitute_expr_map(l, mapping)),
                *op,
                Box::new(substitute_expr_map(r, mapping)),
            ),
            expr.span,
        ),
        ExprNode::Call(f, args) => Expr::with_span(
            ExprNode::Call(f.clone(), args.iter().map(|a| substitute_expr_map(a, mapping)).collect()),
            expr.span,
        ),
        ExprNode::FieldAccess(o, f) => Expr::with_span(
            ExprNode::FieldAccess(Box::new(substitute_expr_map(o, mapping)), f.clone()),
            expr.span,
        ),
        ExprNode::UnaryNot(i) => Expr::with_span(
            ExprNode::UnaryNot(Box::new(substitute_expr_map(i, mapping))),
            expr.span,
        ),
        ExprNode::UnaryNeg(i) => Expr::with_span(
            ExprNode::UnaryNeg(Box::new(substitute_expr_map(i, mapping))),
            expr.span,
        ),
        ExprNode::Old(i) => Expr::with_span(
            ExprNode::Old(Box::new(substitute_expr_map(i, mapping))),
            expr.span,
        ),
        ExprNode::ForAll { var, domain, body } => {
            let new_dom = match domain {
                QuantDomain::Range(lo, hi) => QuantDomain::Range(
                    Box::new(substitute_expr_map(lo, mapping)),
                    Box::new(substitute_expr_map(hi, mapping)),
                ),
                QuantDomain::List(xs) => QuantDomain::List(Box::new(substitute_expr_map(xs, mapping))),
            };
            let mut inner_map = mapping.clone();
            inner_map.remove(var);
            Expr::with_span(
                ExprNode::ForAll {
                    var: var.clone(),
                    domain: new_dom,
                    body: Box::new(substitute_expr_map(body, &inner_map)),
                },
                expr.span,
            )
        }
        ExprNode::Exists { var, domain, body } => {
            let new_dom = match domain {
                QuantDomain::Range(lo, hi) => QuantDomain::Range(
                    Box::new(substitute_expr_map(lo, mapping)),
                    Box::new(substitute_expr_map(hi, mapping)),
                ),
                QuantDomain::List(xs) => QuantDomain::List(Box::new(substitute_expr_map(xs, mapping))),
            };
            let mut inner_map = mapping.clone();
            inner_map.remove(var);
            Expr::with_span(
                ExprNode::Exists {
                    var: var.clone(),
                    domain: new_dom,
                    body: Box::new(substitute_expr_map(body, &inner_map)),
                },
                expr.span,
            )
        }
        _ => expr.clone(),
    }
}

/// Snapshot `old(...)` references inside `expr` by replacing identifiers/fields inside `Old(...)`
/// with their entry-state `old(...)` canonical expressions.
fn collect_old_keys(expr: &Expr, out: &mut HashSet<String>) {
    match &expr.node {
        ExprNode::Old(inner) => {
            if let Some(k) = FactEnv::key_of(inner) {
                out.insert(k);
            }
        }
        ExprNode::Binary(l, _, r) | ExprNode::Comparison(l, _, r) | ExprNode::Logical(l, _, r) => {
            collect_old_keys(l, out);
            collect_old_keys(r, out);
        }
        ExprNode::Call(_, args) | ExprNode::EnumCreate(_, _, args) | ExprNode::ListLiteral(args) => {
            for a in args { collect_old_keys(a, out); }
        }
        ExprNode::UnaryNot(i) | ExprNode::UnaryNeg(i) | ExprNode::FieldAccess(i, _) => {
            collect_old_keys(i, out);
        }
        _ => {}
    }
}

#[derive(Debug, Clone)]
struct CalleeContract {
    params: Vec<String>,
    requires: Vec<(Expr, Span)>,
    ensures: Vec<(Expr, Span)>,
    decreases: Option<Expr>,
    is_total: bool,
    is_ghost: bool,
    is_external: bool,
    is_trusted: bool,
}

fn is_pure_total_builtin(name: &str) -> bool {
    matches!(
        name,
        "length_list"
            | "ep_len"
            | "ep_abs"
            | "string_length"
            | "utf8_length"
            | "byte_length"
            | "concat"
            | "ep_join_text"
            | "int_to_string"
            | "ep_int_to_str"
            | "string_to_int"
            | "int_to_float"
            | "float_to_int"
            | "get_character"
            | "char_at"
            | "char_from_code"
            | "substring"
            | "string_contains"
            | "string_index_of"
            | "string_upper"
            | "string_lower"
            | "string_trim"
            | "string_replace"
            | "create_list"
            | "append_list"
            | "get_list"
            | "set_list"
            | "ep_list_last"
            | "create_map"
            | "map_insert"
            | "map_get_val"
            | "map_contains"
            | "map_size"
            | "ep_auto_to_string"
            | "ep_float_to_string"
    )
}

pub struct ContractVerifier {
    strict: bool,
    smt_mode: SmtMode,
    emit_smt: bool,
    emit_proofs: bool,
    check_overflow: bool,
    no_axioms: bool,
    contracts: HashMap<String, CalleeContract>,
    /// Recursive enum variants: `variant_name -> (enum_name, recursive_field_indices)`
    enum_recursive_fields: HashMap<String, (String, Vec<usize>)>,
    /// Body-less `Lemma` / `ghost` functions (unproven axioms).
    axiom_lemmas: HashSet<String>,
    cache: VerificationCache,
}

impl ContractVerifier {
    pub fn new(program: &Program, strict: bool, cache_base: &Path, use_cache: bool) -> Self {
        let mut contracts = HashMap::new();
        let mut axiom_lemmas = HashSet::new();
        let mut enum_recursive_fields: HashMap<String, (String, Vec<usize>)> = HashMap::new();
        for ed in &program.enum_defs {
            for (vname, fields) in &ed.variants {
                let mut rec_indices = Vec::new();
                for (fi, (_, fty)) in fields.iter().enumerate() {
                    let is_rec = match fty {
                        crate::ast::TypeAnnotation::UserDefined(n)
                        | crate::ast::TypeAnnotation::Generic(n, _) => n == &ed.name,
                        _ => false,
                    };
                    if is_rec {
                        rec_indices.push(fi);
                    }
                }
                if !rec_indices.is_empty() {
                    enum_recursive_fields.insert(vname.clone(), (ed.name.clone(), rec_indices));
                }
            }
        }
        for f in &program.functions {
            let mut reqs = Vec::new();
            let mut enss = Vec::new();
            let mut dec = None;
            let mut has_non_contract_body = false;
            for s in &f.body {
                match &s.node {
                    StmtNode::Requires(e) => reqs.push((e.clone(), s.span)),
                    StmtNode::Ensures(e) => enss.push((e.clone(), s.span)),
                    StmtNode::Decreases(e) if dec.is_none() => dec = Some(e.clone()),
                    StmtNode::Decreases(_) => {}
                    _ => has_non_contract_body = true,
                }
            }
            if f.is_ghost && !has_non_contract_body && !enss.is_empty() {
                axiom_lemmas.insert(f.name.clone());
            }
            contracts.insert(
                f.name.clone(),
                CalleeContract {
                    params: f.params.iter().map(|(p, _, _)| p.clone()).collect(),
                    requires: reqs,
                    ensures: enss,
                    decreases: dec,
                    is_total: f.is_total || f.is_ghost,
                    is_ghost: f.is_ghost,
                    is_external: false,
                    is_trusted: false,
                },
            );
        }
        for md in &program.method_defs {
            let mut reqs = Vec::new();
            let mut enss = Vec::new();
            let mut dec = None;
            for s in &md.body {
                match &s.node {
                    StmtNode::Requires(e) => reqs.push((e.clone(), s.span)),
                    StmtNode::Ensures(e) => enss.push((e.clone(), s.span)),
                    StmtNode::Decreases(e) if dec.is_none() => dec = Some(e.clone()),
                    _ => {}
                }
            }
            let mut params = vec!["self".to_string()];
            params.extend(md.params.iter().map(|(p, _, _)| p.clone()));
            contracts.insert(
                format!("{}_{}", md.struct_name, md.name),
                CalleeContract {
                    params,
                    requires: reqs,
                    ensures: enss,
                    decreases: dec,
                    is_total: md.is_total,
                    is_ghost: false,
                    is_external: false,
                    is_trusted: false,
                },
            );
        }
        for ext in &program.externals {
            let mut reqs = Vec::new();
            let mut enss = Vec::new();
            for c in &ext.contracts {
                match &c.node {
                    StmtNode::Requires(e) => reqs.push((e.clone(), c.span)),
                    StmtNode::Ensures(e) => enss.push((e.clone(), c.span)),
                    _ => {}
                }
            }
            contracts.insert(
                ext.name.clone(),
                CalleeContract {
                    params: ext.params.iter().map(|(p, _, _)| p.clone()).collect(),
                    requires: reqs,
                    ensures: enss,
                    decreases: None,
                    is_total: ext.is_trusted,
                    is_ghost: false,
                    is_external: true,
                    is_trusted: ext.is_trusted,
                },
            );
        }
        Self {
            strict,
            smt_mode: SmtMode::Off,
            emit_smt: false,
            emit_proofs: false,
            check_overflow: false,
            no_axioms: false,
            contracts,
            enum_recursive_fields,
            axiom_lemmas,
            cache: VerificationCache::new(cache_base, use_cache),
        }
    }

    pub fn with_options(mut self, smt_mode: SmtMode, emit_smt: bool, emit_proofs: bool) -> Self {
        self.smt_mode = smt_mode;
        self.emit_smt = emit_smt;
        self.emit_proofs = emit_proofs;
        self
    }

    pub fn with_strict_options(mut self, check_overflow: bool, no_axioms: bool) -> Self {
        self.check_overflow = check_overflow;
        self.no_axioms = no_axioms;
        self
    }

    fn record_cert(
        &self,
        res: &mut VerificationResult,
        fn_name: &str,
        kind: &str,
        obligation: String,
        span: Span,
        term: ProofTerm,
    ) {
        let kernel_verified = ProofKernel::audit_term(&term).is_ok();
        if kernel_verified {
            res.kernel_checked_count += 1;
        }
        res.certificates.push(ProofCertificate {
            fn_name: fn_name.to_string(),
            kind: kind.to_string(),
            obligation,
            span,
            term,
            kernel_verified,
        });
    }

    fn record_smt_vc(
        &self,
        res: &mut VerificationResult,
        fn_name: &str,
        env: &FactEnv,
        cond: &Expr,
        st: &ProofStatus,
        qrec: Option<SmtQueryRecord>,
    ) {
        if let Some(mut qr) = qrec {
            qr.fn_name = fn_name.to_string();
            res.smt_queries.push(qr);
        } else if self.emit_smt {
            if let Some((smt2, sha256)) = crate::smt::build_smt2_query(&env.raw_hyps, cond) {
                let outcome = match st {
                    ProofStatus::Proven => "ProvenByKernel".to_string(),
                    ProofStatus::Violated(_) => "Refuted".to_string(),
                    ProofStatus::Unproven(_) => "Unproven".to_string(),
                };
                res.smt_queries.push(SmtQueryRecord {
                    fn_name: fn_name.to_string(),
                    obligation: fmt_expr(cond),
                    smt2,
                    sha256,
                    outcome,
                });
            }
        }
    }

    /// Frame-preserving collection mutation reasoning for `set_list`, `append_list`, and `pop_list`.
    /// Preserves `length_list(xs)` and any `forall v in xs: P(v)` proven to hold for the newly inserted value,
    /// recording `ProofTerm::FramePreservation` certificates audited by `ProofKernel`.
    fn apply_collection_mutation(
        &self,
        func: &Function,
        expr: &Expr,
        env: &mut FactEnv,
        res: &mut VerificationResult,
    ) {
        let ExprNode::Call(fname, args) = &expr.node else {
            return;
        };
        if fname == "set_list" && args.len() == 3 {
            if let Some(lk) = FactEnv::key_of(&args[0]) {
                let val_expr = &args[2];
                // Length of `xs` is strictly preserved by `set_list`!
                // Retain only universal list quantifiers on `xs` whose body is proven for `val_expr`.
                let old_q = std::mem::take(&mut env.quant_facts);
                let mut kept = Vec::with_capacity(old_q.len());
                for (qv, qdom, qbody) in old_q {
                    let targets_xs = matches!(&qdom, QuantDomain::List(qxs) if FactEnv::key_of(qxs).as_deref() == Some(lk.as_str()));
                    if !targets_xs {
                        kept.push((qv, qdom, qbody));
                        continue;
                    }
                    let mut mp = HashMap::new();
                    mp.insert(qv.clone(), val_expr.clone());
                    let inst = substitute_expr_map(&qbody, &mp);
                    let (st, pf, _) = env.check_with_proof(&inst, self.smt_mode);
                    if matches!(st, ProofStatus::Proven) {
                        res.obligations_proven += 1;
                        self.record_cert(
                            res,
                            &func.name,
                            "frame_preservation",
                            format!("set_list({}) preserves forall {}: {}", lk, qv, fmt_expr(&qbody)),
                            expr.span,
                            ProofTerm::FramePreservation {
                                target: lk.clone(),
                                operation: "set_list",
                                prop_text: fmt_expr(&qbody),
                                elem_proof: Box::new(pf.unwrap_or(ProofTerm::TrivialTrue)),
                            },
                        );
                        kept.push((qv, qdom, qbody));
                    }
                }
                env.quant_facts = kept;
            }
        } else if fname == "append_list" && args.len() == 2 {
            if let Some(lk) = FactEnv::key_of(&args[0]) {
                let val_expr = &args[1];
                let cur = env.list_lens.get(&lk).copied().unwrap_or_else(|| {
                    let mut iv = Interval::top();
                    iv.tighten_min(0);
                    iv
                });
                let next = Interval::add(cur, Interval::exact(1));
                env.list_lens.insert(lk.clone(), next);
                env.intervals.insert(format!("len({})", lk), next);
                let old_q = std::mem::take(&mut env.quant_facts);
                let mut kept = Vec::with_capacity(old_q.len());
                for (qv, qdom, qbody) in old_q {
                    let targets_xs = matches!(&qdom, QuantDomain::List(qxs) if FactEnv::key_of(qxs).as_deref() == Some(lk.as_str()));
                    if !targets_xs {
                        kept.push((qv, qdom, qbody));
                        continue;
                    }
                    let mut mp = HashMap::new();
                    mp.insert(qv.clone(), val_expr.clone());
                    let inst = substitute_expr_map(&qbody, &mp);
                    let (st, pf, _) = env.check_with_proof(&inst, self.smt_mode);
                    if matches!(st, ProofStatus::Proven) {
                        res.obligations_proven += 1;
                        self.record_cert(
                            res,
                            &func.name,
                            "frame_preservation",
                            format!("append_list({}) preserves forall {}: {}", lk, qv, fmt_expr(&qbody)),
                            expr.span,
                            ProofTerm::FramePreservation {
                                target: lk.clone(),
                                operation: "append_list",
                                prop_text: fmt_expr(&qbody),
                                elem_proof: Box::new(pf.unwrap_or(ProofTerm::TrivialTrue)),
                            },
                        );
                        kept.push((qv, qdom, qbody));
                    }
                }
                env.quant_facts = kept;
            }
        } else if fname == "pop_list" && args.len() == 1 {
            if let Some(lk) = FactEnv::key_of(&args[0]) {
                if let Some(&cur) = env.list_lens.get(&lk) {
                    let mut next = Interval::sub(cur, Interval::exact(1));
                    if next.min.is_some_and(|m| m < 0) || next.min.is_none() {
                        next.min = Some(0);
                    }
                    env.list_lens.insert(lk.clone(), next);
                    env.intervals.insert(format!("len({})", lk), next);
                }
                // Removing an element ALWAYS preserves every universal element invariant on `xs`!
                for (qv, qdom, qbody) in &env.quant_facts {
                    if matches!(qdom, QuantDomain::List(qxs) if FactEnv::key_of(qxs).as_deref() == Some(lk.as_str())) {
                        self.record_cert(
                            res,
                            &func.name,
                            "frame_preservation",
                            format!("pop_list({}) preserves forall {}: {}", lk, qv, fmt_expr(qbody)),
                            expr.span,
                            ProofTerm::FramePreservation {
                                target: lk.clone(),
                                operation: "pop_list",
                                prop_text: fmt_expr(qbody),
                                elem_proof: Box::new(ProofTerm::TrivialTrue),
                            },
                        );
                    }
                }
            }
        }
    }

    pub fn verify_program(&self, program: &Program, mir: &MirModule) -> VerificationResult {
        let (scc_of, in_cycle) = compute_call_sccs(mir);
        let mut res = VerificationResult::default();
        let opaque_hashes: BTreeMap<String, String> = collect_opaque_hashes(program);
        let axioms_hash = external_axioms_hash(&program.externals);
        let mir_by_name: HashMap<&str, &crate::mir::MirFunction> =
            mir.functions.iter().map(|f| (f.name.as_str(), f)).collect();
        let allow_cache = !self.emit_proofs && !self.emit_smt && !self.check_overflow && !self.no_axioms;

        // Audit unproven axioms (body-less `Lemma` declarations and `trusted external define`)
        for ext in &program.externals {
            if ext.is_trusted {
                let tag = format!("trusted external {}", ext.name);
                if !res.axioms_used.contains(&tag) {
                    res.axioms_used.push(tag.clone());
                }
                if self.no_axioms {
                    res.errors.push(VerifyError {
                        code: "E0056",
                        message: format!("Axiom '{}' is forbidden under --no-axioms", tag),
                        span: Span::default(),
                        hint: Some("Remove `trusted external` or omit `--no-axioms`.".to_string()),
                        fn_name: ext.name.clone(),
                        obligation: "axiom-free verification".to_string(),
                    });
                }
            }
        }
        for ax_name in &self.axiom_lemmas {
            let tag = format!("body-less lemma {}", ax_name);
            if !res.axioms_used.contains(&tag) {
                res.axioms_used.push(tag.clone());
            }
            if self.no_axioms {
                res.errors.push(VerifyError {
                    code: "E0056",
                    message: format!("Unproven axiom '{}' is forbidden under --no-axioms; provide a proof body", tag),
                    span: Span::default(),
                    hint: Some("Add a body proving the lemma's `ensures`, or omit `--no-axioms`.".to_string()),
                    fn_name: ax_name.clone(),
                    obligation: "axiom-free verification".to_string(),
                });
            }
        }

        for func in &program.functions {
            let empty_callees = std::collections::BTreeSet::new();
            let callees = mir_by_name
                .get(func.name.as_str())
                .map(|m| &m.direct_callees)
                .unwrap_or(&empty_callees);
            let cache_key =
                compute_function_cache_key(func, self.strict, callees, &opaque_hashes, &axioms_hash);
            if allow_cache {
                if let Some(cached) = self.cache.lookup(&cache_key) {
                    res.cache_hits += 1;
                    res.functions_verified += 1;
                    res.proven_bounds_spans.extend(cached.proven_bounds_spans);
                    res.proven_contract_spans.extend(cached.proven_contract_spans);
                    res.proven_div_spans.extend(cached.proven_div_spans);
                    continue;
                }
            }

            let mut fn_res = VerificationResult::default();
            self.verify_function_with_scc(func, &scc_of, &in_cycle, &mut fn_res);
            res.functions_verified += 1;
            res.obligations_proven += fn_res.obligations_proven;
            res.obligations_runtime_checked += fn_res.obligations_runtime_checked;
            res.kernel_checked_count += fn_res.kernel_checked_count;
            res.certificates.extend(fn_res.certificates);
            res.smt_queries.extend(fn_res.smt_queries);
            if fn_res.errors.is_empty() && allow_cache {
                self.cache.store(
                    &cache_key,
                    &CachedFunctionProof {
                        proven_bounds_spans: fn_res.proven_bounds_spans.clone(),
                        proven_contract_spans: fn_res.proven_contract_spans.clone(),
                        proven_div_spans: fn_res.proven_div_spans.clone(),
                    },
                );
            }
            res.errors.extend(fn_res.errors);
            res.warnings.extend(fn_res.warnings);
            res.proven_bounds_spans.extend(fn_res.proven_bounds_spans);
            res.proven_contract_spans.extend(fn_res.proven_contract_spans);
            res.proven_div_spans.extend(fn_res.proven_div_spans);
            res.proven_overflow_spans.extend(fn_res.proven_overflow_spans);
        }

        for md in &program.method_defs {
            let mut params = vec![("self".to_string(), false, None)];
            params.extend(md.params.clone());
            let synth = Function {
                name: format!("{}_{}", md.struct_name, md.name),
                type_params: Vec::new(),
                params,
                mut_borrow_params: md.mut_borrow_params.clone(),
                return_type: md.return_type.clone(),
                body: md.body.clone(),
                is_async: false,
                is_private: false,
                is_total: md.is_total,
                is_ghost: false,
                is_nogc: md.is_nogc,
                doc_comment: None,
            };
            let mut fn_res = VerificationResult::default();
            self.verify_function_with_scc(&synth, &scc_of, &in_cycle, &mut fn_res);
            res.functions_verified += 1;
            res.obligations_proven += fn_res.obligations_proven;
            res.obligations_runtime_checked += fn_res.obligations_runtime_checked;
            res.kernel_checked_count += fn_res.kernel_checked_count;
            res.certificates.extend(fn_res.certificates);
            res.smt_queries.extend(fn_res.smt_queries);
            res.errors.extend(fn_res.errors);
            res.warnings.extend(fn_res.warnings);
            res.proven_bounds_spans.extend(fn_res.proven_bounds_spans);
            res.proven_contract_spans.extend(fn_res.proven_contract_spans);
            res.proven_div_spans.extend(fn_res.proven_div_spans);
            res.proven_overflow_spans.extend(fn_res.proven_overflow_spans);
        }

        res
    }

    fn verify_function_with_scc(
        &self,
        func: &Function,
        scc_of: &HashMap<String, usize>,
        in_cycle: &HashSet<String>,
        res: &mut VerificationResult,
    ) {
        let mut env = FactEnv::default();
        let mut ensures: Vec<(Expr, Span)> = Vec::new();
        let mut fn_decreases: Option<(Expr, Span)> = None;
        let mut old_keys: HashSet<String> = HashSet::new();

        // Collect entry contracts and assume preconditions
        for s in &func.body {
            match &s.node {
                StmtNode::Requires(cond) => env.assume(cond),
                StmtNode::Ensures(cond) => {
                    collect_old_keys(cond, &mut old_keys);
                    ensures.push((cond.clone(), s.span));
                }
                StmtNode::Decreases(expr) if fn_decreases.is_none() => {
                    fn_decreases = Some((expr.clone(), s.span));
                }
                _ => {}
            }
        }

        // Snapshot `old(k)` entry facts into `env`
        for k in &old_keys {
            let old_name = format!("old({})", k);
            if let Some(&iv) = env.intervals.get(k) {
                env.intervals.insert(old_name.clone(), iv);
            }
            env.relations.insert((k.clone(), "==", old_name.clone()));
            env.relations.insert((old_name.clone(), "==", k.clone()));
            env.expr_defs.insert(
                k.clone(),
                Expr::new(ExprNode::Old(Box::new(Expr::new(ExprNode::Identifier(k.clone()))))),
            );
        }

        // Check `decreases` non-negativity at function entry if present
        if let Some((ref dec_expr, dec_span)) = fn_decreases {
            let non_neg_cond = Expr::with_span(
                ExprNode::Comparison(
                    Box::new(dec_expr.clone()),
                    CompOp::GreaterEqual,
                    Box::new(Expr::new(ExprNode::Integer(0))),
                ),
                dec_span,
            );
            match env.check(&non_neg_cond) {
                ProofStatus::Proven => { res.obligations_proven += 1; }
                ProofStatus::Violated(why) => {
                    res.errors.push(VerifyError {
                        code: "E0055",
                        message: format!(
                            "Termination measure '{}' in '{}' can be negative: {}",
                            fmt_expr(dec_expr), func.name, why
                        ),
                        span: dec_span,
                        hint: Some(format!("Add a precondition `requires {} >= 0`.", fmt_expr(dec_expr))),
                        fn_name: func.name.clone(),
                        obligation: format!("{} >= 0", fmt_expr(dec_expr)),
                    });
                }
                ProofStatus::Unproven(_) if self.strict || func.is_total => {
                    res.errors.push(VerifyError {
                        code: "E0055",
                        message: format!(
                            "Cannot prove termination measure '{}' >= 0 in '{}'",
                            fmt_expr(dec_expr), func.name
                        ),
                        span: dec_span,
                        hint: Some(format!("Add `requires {} >= 0` (or `It requires {} >= 0.`).", fmt_expr(dec_expr), fmt_expr(dec_expr))),
                        fn_name: func.name.clone(),
                        obligation: format!("{} >= 0", fmt_expr(dec_expr)),
                    });
                }
                ProofStatus::Unproven(_) => { res.obligations_runtime_checked += 1; }
            }
        }

        let mut proven_ensures_all: HashMap<(usize, usize), bool> = HashMap::new();
        for &(_, sp) in &ensures {
            proven_ensures_all.insert((sp.line, sp.col), true);
        }

        self.verify_stmts(
            func,
            &func.body,
            &mut env,
            &ensures,
            fn_decreases.as_ref(),
            scc_of,
            in_cycle,
            &mut proven_ensures_all,
            res,
        );

        for ((ln, col), all_ok) in proven_ensures_all {
            if all_ok {
                res.proven_contract_spans.insert((ln, col));
            }
        }
    }

    fn verify_stmts(
        &self,
        func: &Function,
        stmts: &[Stmt],
        env: &mut FactEnv,
        ensures: &[(Expr, Span)],
        fn_decreases: Option<&(Expr, Span)>,
        scc_of: &HashMap<String, usize>,
        in_cycle: &HashSet<String>,
        proven_ensures_all: &mut HashMap<(usize, usize), bool>,
        res: &mut VerificationResult,
    ) {
        let mut paths = vec![env.clone()];
        self.verify_stmts_paths(
            func,
            stmts,
            &mut paths,
            ensures,
            fn_decreases,
            scc_of,
            in_cycle,
            proven_ensures_all,
            res,
            false,
        );
        if let Some(first) = paths.into_iter().reduce(|a, b| FactEnv::join(&a, &b)) {
            *env = first;
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn verify_stmts_paths(
        &self,
        func: &Function,
        stmts: &[Stmt],
        paths: &mut Vec<FactEnv>,
        ensures: &[(Expr, Span)],
        fn_decreases: Option<&(Expr, Span)>,
        scc_of: &HashMap<String, usize>,
        in_cycle: &HashSet<String>,
        proven_ensures_all: &mut HashMap<(usize, usize), bool>,
        res: &mut VerificationResult,
        keep_branch_paths: bool,
    ) {
        for stmt in stmts {
            // If every path has returned/broken, skip unreachable code
            if paths.iter().all(|p| !p.reachable) {
                break;
            }
            if !keep_branch_paths && paths.len() > 1 {
                let merged = paths.drain(..).reduce(|a, b| FactEnv::join(&a, &b)).unwrap();
                paths.push(merged);
            }
            match &stmt.node {
                StmtNode::Requires(_) | StmtNode::Ensures(_) | StmtNode::Decreases(_) => {}
                StmtNode::Assert(cond) => {
                    let mut all_proven = true;
                    for env in paths.iter_mut().filter(|e| e.reachable) {
                        let (st, pf, qrec) = env.check_with_proof(cond, self.smt_mode);
                        self.record_smt_vc(res, &func.name, env, cond, &st, qrec);
                        match st {
                            ProofStatus::Proven => {
                                res.obligations_proven += 1;
                                self.record_cert(
                                    res,
                                    &func.name,
                                    "assert",
                                    fmt_expr(cond),
                                    stmt.span,
                                    pf.unwrap_or(ProofTerm::TrivialTrue),
                                );
                            }
                            ProofStatus::Violated(why) => {
                                all_proven = false;
                                res.errors.push(VerifyError {
                                    code: "E0052",
                                    message: format!(
                                        "Assertion '{}' violated in '{}': {}",
                                        fmt_expr(cond), func.name, why
                                    ),
                                    span: stmt.span,
                                    hint: Some("Fix the logic before this assert or strengthen preconditions.".to_string()),
                                    fn_name: func.name.clone(),
                                    obligation: fmt_expr(cond),
                                });
                            }
                            ProofStatus::Unproven(why) => {
                                all_proven = false;
                                if self.strict {
                                    res.errors.push(VerifyError {
                                        code: "E0054",
                                        message: format!(
                                            "Cannot statically prove assertion '{}' in '{}': {}",
                                            fmt_expr(cond), func.name, why
                                        ),
                                        span: stmt.span,
                                        hint: Some("Add an intermediate lemma (`by lemma(...)`) or strengthen preconditions.".to_string()),
                                        fn_name: func.name.clone(),
                                        obligation: fmt_expr(cond),
                                    });
                                } else {
                                    res.obligations_runtime_checked += 1;
                                }
                            }
                        }
                        env.assume(cond);
                    }
                    if all_proven {
                        res.proven_contract_spans.insert((stmt.span.line, stmt.span.col));
                    }
                }
                StmtNode::UseLemma(lemma_name, args) => {
                    if let Some(cc) = self.contracts.get(lemma_name).cloned() {
                        for env in paths.iter_mut().filter(|e| e.reachable) {
                            let mut mapping = HashMap::new();
                            for (p, a) in cc.params.iter().zip(args.iter()) {
                                mapping.insert(p.clone(), a.clone());
                            }
                            let mut req_proofs = Vec::new();
                            let mut reqs_ok = true;
                            for (req_expr, _) in &cc.requires {
                                let inst = substitute_expr_map(req_expr, &mapping);
                                let (st, pf, qrec) = env.check_with_proof(&inst, self.smt_mode);
                                if let Some(mut qr) = qrec {
                                    qr.fn_name = func.name.clone();
                                    res.smt_queries.push(qr);
                                }
                                match st {
                                    ProofStatus::Proven => {
                                        res.obligations_proven += 1;
                                        req_proofs.push(pf.unwrap_or(ProofTerm::TrivialTrue));
                                    }
                                    ProofStatus::Violated(why) => {
                                        reqs_ok = false;
                                        res.errors.push(VerifyError {
                                            code: "E0051",
                                            message: format!(
                                                "Lemma '{}' precondition '{}' violated in '{}': {}",
                                                lemma_name, fmt_expr(req_expr), func.name, why
                                            ),
                                            span: stmt.span,
                                            hint: Some(format!("Ensure `{}` holds before `by {}`.", fmt_expr(&inst), lemma_name)),
                                            fn_name: func.name.clone(),
                                            obligation: fmt_expr(&inst),
                                        });
                                    }
                                    ProofStatus::Unproven(why) => {
                                        reqs_ok = false;
                                        res.errors.push(VerifyError {
                                            code: "E0054",
                                            message: format!(
                                                "Cannot prove precondition '{}' to apply lemma '{}' in '{}': {}",
                                                fmt_expr(req_expr), lemma_name, func.name, why
                                            ),
                                            span: stmt.span,
                                            hint: Some(format!("Establish `{}` before `by {}`.", fmt_expr(&inst), lemma_name)),
                                            fn_name: func.name.clone(),
                                            obligation: fmt_expr(&inst),
                                        });
                                    }
                                }
                            }
                            if reqs_ok {
                                self.record_cert(
                                    res,
                                    &func.name,
                                    "lemma",
                                    format!("by {}(...)", lemma_name),
                                    stmt.span,
                                    ProofTerm::LemmaApply {
                                        lemma_name: lemma_name.clone(),
                                        precondition_proofs: req_proofs,
                                    },
                                );
                                for (ens_expr, _) in &cc.ensures {
                                    let inst = substitute_expr_map(ens_expr, &mapping);
                                    env.assume(&inst);
                                }
                            }
                        }
                    } else {
                        res.errors.push(VerifyError {
                            code: "E0054",
                            message: format!("Unknown lemma '{}' invoked in '{}'", lemma_name, func.name),
                            span: stmt.span,
                            hint: Some("Declare the lemma with `lemma define ...` or `Lemma to ...`.".to_string()),
                            fn_name: func.name.clone(),
                            obligation: format!("lemma {}", lemma_name),
                        });
                    }
                }
                StmtNode::Invariant(cond) => {
                    for env in paths.iter_mut().filter(|e| e.reachable) {
                        let (st, pf, _) = env.check_with_proof(cond, self.smt_mode);
                        match st {
                            ProofStatus::Proven => {
                                res.obligations_proven += 1;
                                res.proven_contract_spans.insert((stmt.span.line, stmt.span.col));
                                self.record_cert(
                                    res,
                                    &func.name,
                                    "invariant",
                                    fmt_expr(cond),
                                    stmt.span,
                                    pf.unwrap_or(ProofTerm::TrivialTrue),
                                );
                            }
                            ProofStatus::Violated(why) => {
                                res.errors.push(VerifyError {
                                    code: "E0053",
                                    message: format!(
                                        "Loop invariant '{}' is violated in '{}': {}",
                                        fmt_expr(cond), func.name, why
                                    ),
                                    span: stmt.span,
                                    hint: Some("Ensure the loop invariant holds before the loop starts and after each iteration.".to_string()),
                                    fn_name: func.name.clone(),
                                    obligation: fmt_expr(cond),
                                });
                            }
                            ProofStatus::Unproven(why) => {
                                if self.strict {
                                    res.errors.push(VerifyError {
                                        code: "E0054",
                                        message: format!(
                                            "Unproven loop invariant '{}' in '{}': {}",
                                            fmt_expr(cond), func.name, why
                                        ),
                                        span: stmt.span,
                                        hint: Some("Establish the invariant with an initialization or `requires` clause.".to_string()),
                                        fn_name: func.name.clone(),
                                        obligation: fmt_expr(cond),
                                    });
                                } else {
                                    res.obligations_runtime_checked += 1;
                                }
                            }
                        }
                        env.assume(cond);
                    }
                }
                StmtNode::Set(dst, expr, _) | StmtNode::GhostSet(dst, expr, _) => {
                    let is_ghost_stmt = matches!(stmt.node, StmtNode::GhostSet(_, _, _));
                    for env in paths.iter_mut().filter(|e| e.reachable) {
                        self.verify_expr(func, expr, env, fn_decreases, scc_of, in_cycle, is_ghost_stmt || func.is_ghost, res);
                        // Frame-preserving collection mutations (`set ok to set_list(...)` / `append_list` / `pop_list`)
                        self.apply_collection_mutation(func, expr, env, res);
                        let iv = env.eval_interval(expr);
                        let fiv = if env.has_float_signal(expr) { Some(env.eval_float_interval(expr)) } else { None };
                        let expanded = env.expand_expr(expr, 3);
                        let list_lit_len = match &expr.node {
                            ExprNode::ListLiteral(items) => Some(Interval::exact(items.len() as i64)),
                            ExprNode::Call(fname, args) if fname == "create_list" && args.is_empty() => {
                                Some(Interval::exact(0))
                            }
                            _ => None,
                        };
                        let callee_ensures_for_dst = if let ExprNode::Call(cname, cargs) = &expr.node {
                            self.contracts.get(cname).map(|cc| (cc.clone(), cargs.clone()))
                        } else {
                            None
                        };
                        env.invalidate_key_keep_lin(dst);
                        env.bind_ssa_assign(dst, expr);
                        let merged_iv = env.intervals.get(dst).copied().map_or(iv, |cur| Interval::meet(cur, iv));
                        env.intervals.insert(dst.clone(), merged_iv);
                        if let Some(f) = fiv {
                            env.float_intervals.insert(dst.clone(), f);
                        }
                        if !matches!(expanded.node, ExprNode::Identifier(ref x) if x == dst) {
                            env.expr_defs.insert(dst.clone(), expanded);
                        }
                        if let Some(len_iv) = list_lit_len {
                            env.list_lens.insert(dst.clone(), len_iv);
                            env.intervals.insert(format!("len({})", dst), len_iv);
                        }
                        // Opaque callee postcondition assumption: bind callee's `ensures` onto `dst`!
                        if let Some((cc, cargs)) = callee_ensures_for_dst {
                            let mut mapping = HashMap::new();
                            for (p, a) in cc.params.iter().zip(cargs.iter()) {
                                mapping.insert(p.clone(), a.clone());
                            }
                            mapping.insert("result".to_string(), Expr::new(ExprNode::Identifier(dst.clone())));
                            for (ens, _) in &cc.ensures {
                                let inst = substitute_expr_map(ens, &mapping);
                                env.assume(&inst);
                            }
                        }
                    }
                }
                StmtNode::FieldSet(obj, field, val) => {
                    for env in paths.iter_mut().filter(|e| e.reachable) {
                        self.verify_expr(func, obj, env, fn_decreases, scc_of, in_cycle, func.is_ghost, res);
                        self.verify_expr(func, val, env, fn_decreases, scc_of, in_cycle, func.is_ghost, res);
                        if let Some(ok) = FactEnv::key_of(obj) {
                            let fk = format!("{}.{}", ok, field);
                            let iv = env.eval_interval(val);
                            let expanded = env.expand_expr(val, 3);
                            env.invalidate_key(&fk);
                            env.intervals.insert(fk.clone(), iv);
                            env.expr_defs.insert(fk, expanded);
                        }
                    }
                }
                StmtNode::Return(ret_expr) => {
                    for env in paths.iter_mut().filter(|e| e.reachable) {
                        self.verify_expr(func, ret_expr, env, fn_decreases, scc_of, in_cycle, func.is_ghost, res);
                        if !ensures.is_empty() {
                            let mut ret_env = env.clone();
                            let ret_iv = ret_env.eval_interval(ret_expr);
                            let ret_fiv = if ret_env.has_float_signal(ret_expr) { Some(ret_env.eval_float_interval(ret_expr)) } else { None };
                            let ret_exp = ret_env.expand_expr(ret_expr, 3);
                            ret_env.invalidate_key_keep_lin("result");
                            ret_env.bind_ssa_assign("result", ret_expr);
                            let merged_ret_iv = ret_env.intervals.get("result").copied().map_or(ret_iv, |cur| Interval::meet(cur, ret_iv));
                            ret_env.intervals.insert("result".to_string(), merged_ret_iv);
                            if let Some(rf) = ret_fiv {
                                ret_env.float_intervals.insert("result".to_string(), rf);
                            }
                            ret_env.expr_defs.insert("result".to_string(), ret_exp);
                            if let Some(rk) = FactEnv::key_of(ret_expr) {
                                ret_env.relations.insert(("result".to_string(), "==", rk.clone()));
                                ret_env.relations.insert((rk, "==", "result".to_string()));
                            }
                            for (ens_cond, ens_span) in ensures {
                                let (st, pf, qrec) = ret_env.check_with_proof(ens_cond, self.smt_mode);
                                self.record_smt_vc(res, &func.name, &ret_env, ens_cond, &st, qrec);
                                match st {
                                    ProofStatus::Proven => {
                                        res.obligations_proven += 1;
                                        self.record_cert(
                                            res,
                                            &func.name,
                                            "ensures",
                                            fmt_expr(ens_cond),
                                            *ens_span,
                                            pf.unwrap_or(ProofTerm::TrivialTrue),
                                        );
                                    }
                                    ProofStatus::Violated(why) => {
                                        proven_ensures_all.insert((ens_span.line, ens_span.col), false);
                                        res.errors.push(VerifyError {
                                            code: "E0052",
                                            message: format!(
                                                "Postcondition '{}' violated at return in '{}': {}",
                                                fmt_expr(ens_cond), func.name, why
                                            ),
                                            span: stmt.span,
                                            hint: Some(format!(
                                                "Return value '{}' fails contract `ensures {}`.",
                                                fmt_expr(ret_expr), fmt_expr(ens_cond)
                                            )),
                                            fn_name: func.name.clone(),
                                            obligation: fmt_expr(ens_cond),
                                        });
                                    }
                                    ProofStatus::Unproven(why) => {
                                        proven_ensures_all.insert((ens_span.line, ens_span.col), false);
                                        if self.strict {
                                            res.errors.push(VerifyError {
                                                code: "E0054",
                                                message: format!(
                                                    "Cannot statically prove postcondition '{}' at return in '{}': {}",
                                                    fmt_expr(ens_cond), func.name, why
                                                ),
                                                span: stmt.span,
                                                hint: Some("Strengthen preconditions or branch guards so the verifier can prove this guarantee.".to_string()),
                                                fn_name: func.name.clone(),
                                                obligation: fmt_expr(ens_cond),
                                            });
                                        } else {
                                            res.obligations_runtime_checked += 1;
                                        }
                                    }
                                }
                            }
                        }
                        env.reachable = false;
                    }
                }
                StmtNode::If(cond, tb, eb) => {
                    let mut next_paths: Vec<FactEnv> = Vec::new();
                    let child_keep = keep_branch_paths && paths.len() <= 4;
                    for env in paths.iter().filter(|e| e.reachable) {
                        self.verify_expr(func, cond, env, fn_decreases, scc_of, in_cycle, func.is_ghost, res);
                        let mut then_paths = vec![{
                            let mut te = env.clone();
                            te.assume(cond);
                            te
                        }];
                        self.verify_stmts_paths(
                            func,
                            tb,
                            &mut then_paths,
                            ensures,
                            fn_decreases,
                            scc_of,
                            in_cycle,
                            proven_ensures_all,
                            res,
                            child_keep,
                        );

                        let mut else_paths = vec![{
                            let mut ee = env.clone();
                            if let Some(neg) = negate_expr(cond) {
                                ee.assume(&neg);
                            }
                            ee
                        }];
                        if let Some(else_stmts) = eb {
                            self.verify_stmts_paths(
                                func,
                                else_stmts,
                                &mut else_paths,
                                ensures,
                                fn_decreases,
                                scc_of,
                                in_cycle,
                                proven_ensures_all,
                                res,
                                child_keep,
                            );
                        }

                        if keep_branch_paths && next_paths.len() + then_paths.len() + else_paths.len() <= 8 {
                            next_paths.extend(then_paths.into_iter().filter(|e| e.reachable));
                            next_paths.extend(else_paths.into_iter().filter(|e| e.reachable));
                        } else {
                            let t_joined = then_paths.into_iter().reduce(|a, b| FactEnv::join(&a, &b));
                            let e_joined = else_paths.into_iter().reduce(|a, b| FactEnv::join(&a, &b));
                            match (t_joined, e_joined) {
                                (Some(t), Some(e)) => next_paths.push(FactEnv::join(&t, &e)),
                                (Some(t), None) => next_paths.push(t),
                                (None, Some(e)) => next_paths.push(e),
                                (None, None) => {}
                            }
                        }
                    }
                    if next_paths.is_empty() {
                        let mut dead = FactEnv::default();
                        dead.reachable = false;
                        next_paths.push(dead);
                    }
                    *paths = next_paths;
                }
                StmtNode::RepeatWhile(cond, body) => {
                    // Merge incoming paths before loop header
                    let mut env = paths
                        .drain(..)
                        .filter(|e| e.reachable)
                        .reduce(|a, b| FactEnv::join(&a, &b))
                        .unwrap_or_default();
                    self.verify_expr(func, cond, &env, fn_decreases, scc_of, in_cycle, func.is_ghost, res);

                    // Extract loop invariants & decreases clauses
                    let mut loop_invs: Vec<(&Expr, Span)> = Vec::new();
                    let mut loop_dec: Option<(&Expr, Span)> = None;
                    for s in body {
                        match &s.node {
                            StmtNode::Invariant(c) => loop_invs.push((c, s.span)),
                            StmtNode::Decreases(d) if loop_dec.is_none() => loop_dec = Some((d, s.span)),
                            _ => {}
                        }
                    }

                    // Check totality requirement: loops in `total` functions MUST have `decreases`
                    if func.is_total && loop_dec.is_none() {
                        res.errors.push(VerifyError {
                            code: "E0055",
                            message: format!(
                                "Total function '{}' contains a loop without a `decreases` termination measure",
                                func.name
                            ),
                            span: stmt.span,
                            hint: Some("Add `decreases <expr>` (or `Decreasing <expr>.`) inside the loop body to prove termination.".to_string()),
                            fn_name: func.name.clone(),
                            obligation: "loop termination measure".to_string(),
                        });
                    }

                    // 1. BASE CASE: Verify every loop invariant holds on ENTRY
                    let mut base_proofs: Vec<Option<ProofTerm>> = Vec::with_capacity(loop_invs.len());
                    for &(inv, isp) in &loop_invs {
                        let (st, pf, qrec) = env.check_with_proof(inv, self.smt_mode);
                        self.record_smt_vc(res, &func.name, &env, inv, &st, qrec);
                        match st {
                            ProofStatus::Proven => {
                                res.obligations_proven += 1;
                                base_proofs.push(Some(pf.unwrap_or(ProofTerm::TrivialTrue)));
                            }
                            ProofStatus::Violated(why) => {
                                base_proofs.push(None);
                                res.errors.push(VerifyError {
                                    code: "E0053",
                                    message: format!(
                                        "Loop invariant '{}' fails on loop entry in '{}': {}",
                                        fmt_expr(inv), func.name, why
                                    ),
                                    span: isp,
                                    hint: Some("Initialize variables before the loop so the invariant holds initially.".to_string()),
                                    fn_name: func.name.clone(),
                                    obligation: fmt_expr(inv),
                                });
                            }
                            ProofStatus::Unproven(why) if self.strict => {
                                base_proofs.push(None);
                                res.errors.push(VerifyError {
                                    code: "E0054",
                                    message: format!(
                                        "Cannot prove loop invariant '{}' on entry in '{}': {}",
                                        fmt_expr(inv), func.name, why
                                    ),
                                    span: isp,
                                    hint: Some("Establish the invariant before entering the loop.".to_string()),
                                    fn_name: func.name.clone(),
                                    obligation: fmt_expr(inv),
                                });
                            }
                            ProofStatus::Unproven(_) => {
                                base_proofs.push(None);
                                res.obligations_runtime_checked += 1;
                            }
                        }
                    }

                    // 2. Build widened loop-iteration entry state (sound: drop facts on mutated vars, assume cond + invariants)
                    let mut mutated = HashSet::new();
                    collect_mutated_vars(body, &mut mutated);
                    let mut loop_env = env.clone();
                    for v in &mutated {
                        let prev_iv = loop_env.intervals.get(v).copied();
                        loop_env.invalidate_key(v);
                        if let Some(piv) = prev_iv {
                            if piv.min.is_some_and(|m| m >= 0) && is_var_only_incremented(body, v) {
                                let mut widened = Interval::top();
                                widened.tighten_min(piv.min.unwrap());
                                loop_env.intervals.insert(v.clone(), widened);
                                if let Some(ge) = LinExpr::var(v)
                                    .scale(-1)
                                    .and_then(|neg| neg.add(&LinExpr::constant(piv.min.unwrap())))
                                {
                                    loop_env.add_lin_ineq(LinIneq::le_zero(ge));
                                }
                            }
                        }
                    }
                    loop_env.assume(cond);
                    for &(inv, _) in &loop_invs {
                        loop_env.assume(inv);
                    }

                    // Snapshot `decreases` measure at iteration start (`__dec_before__ == dec_expr`) & check >= 0
                    if let Some((dec_expr, dec_span)) = loop_dec {
                        let dec_ge0 = Expr::with_span(
                            ExprNode::Comparison(
                                Box::new(dec_expr.clone()),
                                CompOp::GreaterEqual,
                                Box::new(Expr::new(ExprNode::Integer(0))),
                            ),
                            dec_span,
                        );
                        let (st0, pf0, _) = loop_env.check_with_proof(&dec_ge0, self.smt_mode);
                        match st0 {
                            ProofStatus::Proven => {
                                res.obligations_proven += 1;
                                self.record_cert(
                                    res,
                                    &func.name,
                                    "decreases_nonneg",
                                    fmt_expr(&dec_ge0),
                                    dec_span,
                                    pf0.unwrap_or(ProofTerm::TrivialTrue),
                                );
                            }
                            ProofStatus::Violated(why) => {
                                res.errors.push(VerifyError {
                                    code: "E0055",
                                    message: format!(
                                        "Loop termination measure '{}' can be negative in '{}': {}",
                                        fmt_expr(dec_expr), func.name, why
                                    ),
                                    span: dec_span,
                                    hint: Some("Ensure the termination measure stays >= 0 whenever the loop condition holds.".to_string()),
                                    fn_name: func.name.clone(),
                                    obligation: format!("{} >= 0", fmt_expr(dec_expr)),
                                });
                            }
                            ProofStatus::Unproven(_) if self.strict || func.is_total => {
                                res.errors.push(VerifyError {
                                    code: "E0055",
                                    message: format!(
                                        "Cannot prove loop termination measure '{}' >= 0 in '{}'",
                                        fmt_expr(dec_expr), func.name
                                    ),
                                    span: dec_span,
                                    hint: Some("Add a loop invariant establishing that the decreases measure is non-negative.".to_string()),
                                    fn_name: func.name.clone(),
                                    obligation: format!("{} >= 0", fmt_expr(dec_expr)),
                                });
                            }
                            ProofStatus::Unproven(_) => {}
                        }
                        loop_env.bind_ssa_assign("__dec_before__", dec_expr);
                    }

                    // 3. Execute loop body tracking separate branch paths (for binary search, conditional updates, etc.)
                    let body_non_inv: Vec<Stmt> = body
                        .iter()
                        .filter(|s| !matches!(s.node, StmtNode::Invariant(_) | StmtNode::Decreases(_)))
                        .cloned()
                        .collect();
                    let mut loop_post_paths = vec![loop_env];
                    let keep_loop_paths = !loop_invs.is_empty() || loop_dec.is_some();
                    self.verify_stmts_paths(
                        func,
                        &body_non_inv,
                        &mut loop_post_paths,
                        ensures,
                        fn_decreases,
                        scc_of,
                        in_cycle,
                        proven_ensures_all,
                        res,
                        keep_loop_paths,
                    );
                    let reachable_backedges: Vec<&FactEnv> =
                        loop_post_paths.iter().filter(|e| e.reachable).collect();

                    // 4. INDUCTIVE STEP: Re-prove every loop invariant at EVERY reachable back-edge!
                    for (idx, &(inv, isp)) in loop_invs.iter().enumerate() {
                        let mut step_all_proven = true;
                        let mut step_proofs: Vec<ProofTerm> = Vec::new();
                        for post_env in &reachable_backedges {
                            let (st, pf, qrec) = post_env.check_with_proof(inv, self.smt_mode);
                            self.record_smt_vc(res, &func.name, post_env, inv, &st, qrec);
                            match st {
                                ProofStatus::Proven => {
                                    res.obligations_proven += 1;
                                    step_proofs.push(pf.unwrap_or(ProofTerm::TrivialTrue));
                                }
                                ProofStatus::Violated(why) => {
                                    step_all_proven = false;
                                    res.errors.push(VerifyError {
                                        code: "E0053",
                                        message: format!(
                                            "Loop invariant '{}' is NOT preserved by loop body in '{}': {}",
                                            fmt_expr(inv), func.name, why
                                        ),
                                        span: isp,
                                        hint: Some("Fix the loop body or weaken the invariant so it still holds at the end of every iteration.".to_string()),
                                        fn_name: func.name.clone(),
                                        obligation: format!("inductive({})", fmt_expr(inv)),
                                    });
                                }
                                ProofStatus::Unproven(why) => {
                                    step_all_proven = false;
                                    if self.strict {
                                        res.errors.push(VerifyError {
                                            code: "E0054",
                                            message: format!(
                                                "Cannot prove inductive preservation of loop invariant '{}' in '{}': {}",
                                                fmt_expr(inv), func.name, why
                                            ),
                                            span: isp,
                                            hint: Some("Strengthen the loop invariants or branch guards so preservation is provable.".to_string()),
                                            fn_name: func.name.clone(),
                                            obligation: format!("inductive({})", fmt_expr(inv)),
                                        });
                                    } else {
                                        res.obligations_runtime_checked += 1;
                                    }
                                }
                            }
                        }
                        if step_all_proven {
                            if let Some(base_pf) = base_proofs.get(idx).and_then(|o| o.clone()) {
                                res.proven_contract_spans.insert((isp.line, isp.col));
                                let step_pf = step_proofs
                                    .into_iter()
                                    .reduce(|a, b| ProofTerm::AndIntro(Box::new(a), Box::new(b)))
                                    .unwrap_or(ProofTerm::TrivialTrue);
                                self.record_cert(
                                    res,
                                    &func.name,
                                    "loop_induction",
                                    fmt_expr(inv),
                                    isp,
                                    ProofTerm::LoopInduction {
                                        invariant_text: fmt_expr(inv),
                                        base: Box::new(base_pf),
                                        step: Box::new(step_pf),
                                    },
                                );
                            }
                        }
                    }

                    // 5. STRICT TERMINATION CHECK: Prove `dec_expr < __dec_before__` at EVERY reachable back-edge!
                    if let Some((dec_expr, dec_span)) = loop_dec {
                        let strict_dec = Expr::with_span(
                            ExprNode::Comparison(
                                Box::new(dec_expr.clone()),
                                CompOp::LessThan,
                                Box::new(Expr::new(ExprNode::Identifier("__dec_before__".to_string()))),
                            ),
                            dec_span,
                        );
                        for post_env in &reachable_backedges {
                            let (st, pf, qrec) = post_env.check_with_proof(&strict_dec, self.smt_mode);
                            if let Some(mut qr) = qrec {
                                qr.fn_name = func.name.clone();
                                res.smt_queries.push(qr);
                            }
                            match st {
                                ProofStatus::Proven => {
                                    res.obligations_proven += 1;
                                    self.record_cert(
                                        res,
                                        &func.name,
                                        "loop_decreases",
                                        format!("{} strictly decreases", fmt_expr(dec_expr)),
                                        dec_span,
                                        pf.unwrap_or(ProofTerm::TrivialTrue),
                                    );
                                }
                                ProofStatus::Violated(why) => {
                                    res.errors.push(VerifyError {
                                        code: "E0055",
                                        message: format!(
                                            "Loop termination measure '{}' does not strictly decrease in '{}': {}",
                                            fmt_expr(dec_expr), func.name, why
                                        ),
                                        span: dec_span,
                                        hint: Some(format!("Ensure '{}' strictly decreases on every path through the loop.", fmt_expr(dec_expr))),
                                        fn_name: func.name.clone(),
                                        obligation: format!("{} strictly decreases", fmt_expr(dec_expr)),
                                    });
                                }
                                ProofStatus::Unproven(_) if self.strict || func.is_total => {
                                    res.errors.push(VerifyError {
                                        code: "E0055",
                                        message: format!(
                                            "Cannot statically prove loop termination measure '{}' strictly decreases in '{}'",
                                            fmt_expr(dec_expr), func.name
                                        ),
                                        span: dec_span,
                                        hint: Some(format!("Ensure every iteration strictly lowers '{}'.", fmt_expr(dec_expr))),
                                        fn_name: func.name.clone(),
                                        obligation: format!("{} strictly decreases", fmt_expr(dec_expr)),
                                    });
                                }
                                ProofStatus::Unproven(_) => {
                                    res.obligations_runtime_checked += 1;
                                }
                            }
                        }
                    }

                    // 6. After loop exits: widen mutated vars, preserve invariants + negated condition
                    for v in &mutated {
                        env.invalidate_key(v);
                    }
                    for &(inv, _) in &loop_invs {
                        env.assume(inv);
                    }
                    if let Some(neg) = negate_expr(cond) {
                        env.assume(&neg);
                    }
                    paths.push(env);
                }
                StmtNode::ForEach(lv, iter_expr, body) => {
                    for env in paths.iter_mut().filter(|e| e.reachable) {
                        self.verify_expr(func, iter_expr, env, fn_decreases, scc_of, in_cycle, func.is_ghost, res);
                        let mut loop_env = env.clone();
                        loop_env.invalidate_key(lv);
                        self.verify_stmts(func, body, &mut loop_env, ensures, fn_decreases, scc_of, in_cycle, proven_ensures_all, res);
                        let mut mutated = HashSet::new();
                        collect_mutated_vars(body, &mut mutated);
                        for v in mutated {
                            env.invalidate_key(&v);
                        }
                    }
                }
                StmtNode::Match(scrut, arms) => {
                    for env in paths.iter_mut().filter(|e| e.reachable) {
                        self.verify_expr(func, scrut, env, fn_decreases, scc_of, in_cycle, func.is_ghost, res);
                        let scrut_ident = match &scrut.node {
                            ExprNode::Identifier(n) => Some(n.clone()),
                            _ => None,
                        };
                        let mut joined: Option<FactEnv> = None;
                        for (vname, bindings, arm_body) in arms {
                            let mut arm_env = env.clone();
                            for b in bindings { arm_env.invalidate_key(b); }
                            // Record structural subterm ordering for inductive enum recursion!
                            if let (Some(ref parent_name), Some((_, rec_indices))) = (&scrut_ident, self.enum_recursive_fields.get(vname)) {
                                for &fi in rec_indices {
                                    if let Some(child_b) = bindings.get(fi) {
                                        if child_b != "_" && child_b != parent_name {
                                            arm_env.structural_subterms.insert(child_b.clone(), parent_name.clone());
                                        }
                                    }
                                }
                            }
                            self.verify_stmts(func, arm_body, &mut arm_env, ensures, fn_decreases, scc_of, in_cycle, proven_ensures_all, res);
                            joined = Some(match joined {
                                None => arm_env,
                                Some(prev) => FactEnv::join(&prev, &arm_env),
                            });
                        }
                        if let Some(j) = joined { *env = j; }
                    }
                }
                StmtNode::Display(e) | StmtNode::ExprStmt(e) | StmtNode::MatchGuard(e) => {
                    for env in paths.iter_mut().filter(|e| e.reachable) {
                        self.verify_expr(func, e, env, fn_decreases, scc_of, in_cycle, func.is_ghost, res);
                        self.apply_collection_mutation(func, e, env, res);
                    }
                }
                StmtNode::Send(v, c) => {
                    for env in paths.iter().filter(|e| e.reachable) {
                        self.verify_expr(func, v, env, fn_decreases, scc_of, in_cycle, func.is_ghost, res);
                        self.verify_expr(func, c, env, fn_decreases, scc_of, in_cycle, func.is_ghost, res);
                    }
                }
                StmtNode::Spawn(f, args) => {
                    for env in paths.iter().filter(|e| e.reachable) {
                        for a in args { self.verify_expr(func, a, env, fn_decreases, scc_of, in_cycle, func.is_ghost, res); }
                    }
                    if func.is_total {
                        res.errors.push(VerifyError {
                            code: "E0056",
                            message: format!("Total function '{}' cannot spawn concurrent task '{}'", func.name, f),
                            span: stmt.span,
                            hint: Some("Remove `total` / `always finishes` or avoid spawning threads inside a total function.".to_string()),
                            fn_name: func.name.clone(),
                            obligation: "totality (no spawn)".to_string(),
                        });
                    }
                }
                StmtNode::Break => {
                    for env in paths.iter_mut() {
                        env.reachable = false;
                    }
                }
                StmtNode::Continue => {}
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn verify_expr(
        &self,
        func: &Function,
        expr: &Expr,
        env: &FactEnv,
        fn_decreases: Option<&(Expr, Span)>,
        scc_of: &HashMap<String, usize>,
        in_cycle: &HashSet<String>,
        in_ghost_ctx: bool,
        res: &mut VerificationResult,
    ) {
        match &expr.node {
            ExprNode::Binary(l, op, r) => {
                self.verify_expr(func, l, env, fn_decreases, scc_of, in_cycle, in_ghost_ctx, res);
                self.verify_expr(func, r, env, fn_decreases, scc_of, in_cycle, in_ghost_ctx, res);
                // Signed 64-bit integer overflow verification (`--check-overflow`)
                if self.check_overflow && matches!(op, Op::Add | Op::Sub | Op::Mul) && !env.has_float_signal(l) && !env.has_float_signal(r) {
                    let op_s = match op {
                        Op::Add => "+",
                        Op::Sub => "-",
                        Op::Mul => "*",
                        _ => "+",
                    };
                    let a = env.eval_interval(l);
                    let b = env.eval_interval(r);
                    if let (Some(a0), Some(a1), Some(b0), Some(b1)) = (a.min, a.max, b.min, b.max) {
                        if ProofKernel::check_no_overflow64(op_s, (a0, a1), (b0, b1)).is_ok() {
                            res.obligations_proven += 1;
                            res.proven_overflow_spans.insert((expr.span.line, expr.span.col));
                            self.record_cert(
                                res,
                                &func.name,
                                "no_overflow_64",
                                format!("no_overflow64({})", fmt_expr(expr)),
                                expr.span,
                                ProofTerm::NoOverflow64 { op: op_s, lhs_range: (a0, a1), rhs_range: (b0, b1) },
                            );
                        } else {
                            // Check if ALL corners overflow (guaranteed overflow -> E0057!)
                            let corners: Vec<i128> = match op {
                                Op::Add => vec![a0 as i128 + b0 as i128, a1 as i128 + b1 as i128],
                                Op::Sub => vec![a0 as i128 - b1 as i128, a1 as i128 - b0 as i128],
                                Op::Mul => vec![
                                    a0 as i128 * b0 as i128,
                                    a0 as i128 * b1 as i128,
                                    a1 as i128 * b0 as i128,
                                    a1 as i128 * b1 as i128,
                                ],
                                _ => vec![],
                            };
                            let all_oob = !corners.is_empty()
                                && corners.iter().all(|&v| v < i64::MIN as i128 || v > i64::MAX as i128);
                            if all_oob {
                                res.errors.push(VerifyError {
                                    code: "E0057",
                                    message: format!(
                                        "Signed 64-bit integer overflow statically guaranteed in '{}' ({})",
                                        func.name, fmt_expr(expr)
                                    ),
                                    span: expr.span,
                                    hint: Some("Bound operand ranges so the result fits in 64-bit signed integer range.".to_string()),
                                    fn_name: func.name.clone(),
                                    obligation: format!("no_overflow64({})", fmt_expr(expr)),
                                });
                            } else if self.strict {
                                res.errors.push(VerifyError {
                                    code: "E0054",
                                    message: format!(
                                        "Cannot statically prove '{}' cannot overflow i64 in '{}'",
                                        fmt_expr(expr), func.name
                                    ),
                                    span: expr.span,
                                    hint: Some("Add upper/lower bounds (`requires`) so the interval fits inside i64.".to_string()),
                                    fn_name: func.name.clone(),
                                    obligation: format!("no_overflow64({})", fmt_expr(expr)),
                                });
                            } else {
                                res.obligations_runtime_checked += 1;
                            }
                        }
                    } else if self.strict {
                        res.errors.push(VerifyError {
                            code: "E0054",
                            message: format!(
                                "Cannot statically prove '{}' cannot overflow i64 in '{}' (unbounded operand)",
                                fmt_expr(expr), func.name
                            ),
                            span: expr.span,
                            hint: Some("Add upper and lower `requires` bounds on both operands.".to_string()),
                            fn_name: func.name.clone(),
                            obligation: format!("no_overflow64({})", fmt_expr(expr)),
                        });
                    } else {
                        res.obligations_runtime_checked += 1;
                    }
                }
                if matches!(op, Op::Div | Op::Mod) {
                    let nz_cond = Expr::with_span(
                        ExprNode::Comparison(
                            r.clone(),
                            CompOp::NotEquals,
                            Box::new(Expr::new(ExprNode::Integer(0))),
                        ),
                        expr.span,
                    );
                    let (st, pf, qrec) = env.check_with_proof(&nz_cond, self.smt_mode);
                    self.record_smt_vc(res, &func.name, env, &nz_cond, &st, qrec);
                    match st {
                        ProofStatus::Proven => {
                            res.obligations_proven += 1;
                            res.proven_div_spans.insert((expr.span.line, expr.span.col));
                            self.record_cert(
                                res,
                                &func.name,
                                "div_nonzero",
                                format!("{} != 0", fmt_expr(r)),
                                expr.span,
                                pf.unwrap_or(ProofTerm::TrivialTrue),
                            );
                        }
                        ProofStatus::Violated(_) => {
                            if func.is_total || self.strict {
                                res.errors.push(VerifyError {
                                    code: "E0056",
                                    message: format!(
                                        "Division/modulo by zero in '{}': divisor '{}' is statically 0",
                                        func.name, fmt_expr(r)
                                    ),
                                    span: expr.span,
                                    hint: Some("Guard against a zero divisor or add a `requires` precondition.".to_string()),
                                    fn_name: func.name.clone(),
                                    obligation: format!("{} != 0", fmt_expr(r)),
                                });
                            }
                        }
                        ProofStatus::Unproven(_) if func.is_total => {
                            res.errors.push(VerifyError {
                                code: "E0056",
                                message: format!(
                                    "Total function '{}' divides by '{}' without proving it is non-zero",
                                    func.name, fmt_expr(r)
                                ),
                                span: expr.span,
                                hint: Some(format!(
                                    "Add `requires {} != 0` (or `It requires {} != 0.`) or guard with `if {} != 0:`.",
                                    fmt_expr(r), fmt_expr(r), fmt_expr(r)
                                )),
                                fn_name: func.name.clone(),
                                obligation: format!("{} != 0", fmt_expr(r)),
                            });
                        }
                        ProofStatus::Unproven(_) => {}
                    }
                }
            }
            ExprNode::Comparison(l, _, r) | ExprNode::Logical(l, _, r) => {
                self.verify_expr(func, l, env, fn_decreases, scc_of, in_cycle, in_ghost_ctx, res);
                self.verify_expr(func, r, env, fn_decreases, scc_of, in_cycle, in_ghost_ctx, res);
            }
            ExprNode::Call(callee, args) => {
                for a in args {
                    self.verify_expr(func, a, env, fn_decreases, scc_of, in_cycle, in_ghost_ctx, res);
                }

                // 0. Ghost/lemma calls are forbidden inside executable runtime expressions
                if !in_ghost_ctx {
                    if let Some(cc) = self.contracts.get(callee) {
                        if cc.is_ghost {
                            res.errors.push(VerifyError {
                                code: "E0056",
                                message: format!(
                                    "Cannot call ghost/lemma function '{}' from executable runtime code in '{}'",
                                    callee, func.name
                                ),
                                span: expr.span,
                                hint: Some(format!("Use `by {}(...)` as a proof statement, or call it inside `ghost` / contract clauses.", callee)),
                                fn_name: func.name.clone(),
                                obligation: "ghost erasure separation".to_string(),
                            });
                        }
                    }
                }

                // 1. Static bounds-check elimination on `get_list` / `set_list`
                if (callee == "get_list" || callee == "set_list") && args.len() >= 2 {
                    if let Some(bpf) = env.is_index_in_bounds_with_proof(&args[0], &args[1]) {
                        res.proven_bounds_spans.insert((expr.span.line, expr.span.col));
                        res.obligations_proven += 1;
                        self.record_cert(
                            res,
                            &func.name,
                            "bounds",
                            format!("0 <= {} < length_list({})", fmt_expr(&args[1]), fmt_expr(&args[0])),
                            expr.span,
                            bpf,
                        );
                    } else if self.strict && func.is_total {
                        res.errors.push(VerifyError {
                            code: "E0054",
                            message: format!(
                                "Cannot statically prove list index '{}' is within bounds of '{}' in total function '{}'",
                                fmt_expr(&args[1]), fmt_expr(&args[0]), func.name
                            ),
                            span: expr.span,
                            hint: Some(format!(
                                "Add `requires {} >= 0 and {} < length_list({})`.",
                                fmt_expr(&args[1]), fmt_expr(&args[1]), fmt_expr(&args[0])
                            )),
                            fn_name: func.name.clone(),
                            obligation: format!("0 <= {} < length_list({})", fmt_expr(&args[1]), fmt_expr(&args[0])),
                        });
                    }
                }

                // 2. Self-recursion AND mutual-recursion termination check via Tarjan SCC!
                let is_same_scc_cycle = in_cycle.contains(&func.name)
                    && (callee == &func.name
                        || (scc_of.get(&func.name).is_some()
                            && scc_of.get(&func.name) == scc_of.get(callee)));
                if is_same_scc_cycle {
                    let callee_dec_and_params: Option<(Expr, Vec<String>)> = if callee == &func.name {
                        fn_decreases.map(|(d, _)| (d.clone(), func.params.iter().map(|(p, _, _)| p.clone()).collect()))
                    } else {
                        self.contracts
                            .get(callee)
                            .and_then(|cc| cc.decreases.clone().map(|d| (d, cc.params.clone())))
                    };
                    if let (Some((caller_dec, _)), Some((callee_dec, callee_params))) = (fn_decreases, callee_dec_and_params) {
                        let mut mapping = HashMap::new();
                        for (p, a) in callee_params.iter().zip(args.iter()) {
                            mapping.insert(p.clone(), a.clone());
                        }
                        let next_measure = substitute_expr_map(&callee_dec, &mapping);
                        let dec_cond = Expr::with_span(
                            ExprNode::Comparison(
                                Box::new(next_measure.clone()),
                                CompOp::LessThan,
                                Box::new(caller_dec.clone()),
                            ),
                            expr.span,
                        );
                        let (st, pf, qrec) = env.check_with_proof(&dec_cond, self.smt_mode);
                        if let Some(mut qr) = qrec {
                            qr.fn_name = func.name.clone();
                            res.smt_queries.push(qr);
                        }
                        match st {
                            ProofStatus::Proven => {
                                res.obligations_proven += 1;
                                self.record_cert(
                                    res,
                                    &func.name,
                                    "recursive_decreases",
                                    format!("{} < {}", fmt_expr(&next_measure), fmt_expr(caller_dec)),
                                    expr.span,
                                    pf.unwrap_or(ProofTerm::TrivialTrue),
                                );
                            }
                            ProofStatus::Violated(why) => {
                                res.errors.push(VerifyError {
                                    code: "E0055",
                                    message: format!(
                                        "Recursive call '{}' does not decrease termination measure '{}': {}",
                                        callee, fmt_expr(caller_dec), why
                                    ),
                                    span: expr.span,
                                    hint: Some(format!("Ensure {} < {} on every recursive call.", fmt_expr(&next_measure), fmt_expr(caller_dec))),
                                    fn_name: func.name.clone(),
                                    obligation: format!("{} < {}", fmt_expr(&next_measure), fmt_expr(caller_dec)),
                                });
                            }
                            ProofStatus::Unproven(_) if self.strict || func.is_total => {
                                res.errors.push(VerifyError {
                                    code: "E0055",
                                    message: format!(
                                        "Cannot prove recursive call '{}' decreases '{}' ({} < {})",
                                        callee, fmt_expr(caller_dec), fmt_expr(&next_measure), fmt_expr(caller_dec)
                                    ),
                                    span: expr.span,
                                    hint: Some("Guard the base case before recursing (e.g. `if n <= 0: return ...`).".to_string()),
                                    fn_name: func.name.clone(),
                                    obligation: format!("{} < {}", fmt_expr(&next_measure), fmt_expr(caller_dec)),
                                });
                            }
                            ProofStatus::Unproven(_) => {}
                        }
                    } else if callee == &func.name {
                        // Structural induction check over recursive `define choice` enum!
                        let mut struct_ok = None;
                        for ((pname, _, pty), arg) in func.params.iter().zip(args.iter()) {
                            if let ExprNode::Identifier(arg_name) = &arg.node {
                                if env.is_structural_descendant(arg_name, pname) {
                                    let ename = match pty {
                                        Some(crate::ast::TypeAnnotation::UserDefined(n))
                                        | Some(crate::ast::TypeAnnotation::Generic(n, _)) => n.clone(),
                                        _ => "RecursiveEnum".to_string(),
                                    };
                                    struct_ok = Some((ename, pname.clone(), arg_name.clone()));
                                    break;
                                }
                            }
                        }
                        if let Some((ename, pname, child)) = struct_ok {
                            res.obligations_proven += 1;
                            self.record_cert(
                                res,
                                &func.name,
                                "structural_induction",
                                format!("{} <struct {}", child, pname),
                                expr.span,
                                ProofTerm::StructuralInduction {
                                    enum_name: ename,
                                    fn_name: func.name.clone(),
                                    base_cases: vec!["non-recursive variant".to_string()],
                                    inductive_steps: vec![(child, ProofTerm::TrivialTrue)],
                                },
                            );
                        } else if func.is_total {
                            res.errors.push(VerifyError {
                                code: "E0055",
                                message: format!(
                                    "Total recursive/mutually-recursive function '{}' (calling '{}') must declare a `decreases` termination measure or recurse on a strictly smaller enum sub-variant",
                                    func.name, callee
                                ),
                                span: expr.span,
                                hint: Some("Add `decreases <expr>` (or `Decreasing <expr>.`) or recurse on a matched enum sub-field.".to_string()),
                                fn_name: func.name.clone(),
                                obligation: "recursive termination measure".to_string(),
                            });
                        }
                    } else if func.is_total {
                        res.errors.push(VerifyError {
                            code: "E0055",
                            message: format!(
                                "Total recursive/mutually-recursive function '{}' (calling '{}') must declare a `decreases` termination measure on every function in the cycle",
                                func.name, callee
                            ),
                            span: expr.span,
                            hint: Some("Add `decreases <expr>` (or `Decreasing <expr>.`) to each function in the recursive cycle.".to_string()),
                            fn_name: func.name.clone(),
                            obligation: "recursive termination measure".to_string(),
                        });
                    }
                }

                // 3. Callee `requires` verification + totality check (opaque-by-default!)
                if let Some(cc) = self.contracts.get(callee) {
                    if func.is_total && !cc.is_total && callee != &func.name {
                        let detail = if cc.is_external && !cc.is_trusted {
                            format!(
                                "Total function '{}' cannot call untrusted external FFI function '{}'",
                                func.name, callee
                            )
                        } else {
                            format!(
                                "Total function '{}' cannot call non-total function '{}'",
                                func.name, callee
                            )
                        };
                        let hint = if cc.is_external && !cc.is_trusted {
                            format!("Mark '{}' as `trusted external define` after auditing its C implementation.", callee)
                        } else {
                            format!("Mark '{}' as `total` / `It always finishes.`.", callee)
                        };
                        res.errors.push(VerifyError {
                            code: "E0056",
                            message: detail,
                            span: expr.span,
                            hint: Some(hint),
                            fn_name: func.name.clone(),
                            obligation: format!("callee '{}' is total", callee),
                        });
                    }

                    if !cc.requires.is_empty() && cc.params.len() == args.len() {
                        let mut mapping = HashMap::new();
                        for (p, a) in cc.params.iter().zip(args.iter()) {
                            mapping.insert(p.clone(), a.clone());
                        }
                        for (req_expr, _) in &cc.requires {
                            let inst = substitute_expr_map(req_expr, &mapping);
                            let (st, pf, qrec) = env.check_with_proof(&inst, self.smt_mode);
                            self.record_smt_vc(res, &func.name, env, &inst, &st, qrec);
                            match st {
                                ProofStatus::Proven => {
                                    res.obligations_proven += 1;
                                    self.record_cert(
                                        res,
                                        &func.name,
                                        "requires",
                                        fmt_expr(&inst),
                                        expr.span,
                                        pf.unwrap_or(ProofTerm::TrivialTrue),
                                    );
                                }
                                ProofStatus::Violated(why) => {
                                    res.errors.push(VerifyError {
                                        code: "E0051",
                                        message: format!(
                                            "Precondition '{}' of '{}' is violated at call site in '{}': {}",
                                            fmt_expr(req_expr), callee, func.name, why
                                        ),
                                        span: expr.span,
                                        hint: Some(format!("Caller must satisfy `{}`.", fmt_expr(&inst))),
                                        fn_name: func.name.clone(),
                                        obligation: fmt_expr(&inst),
                                    });
                                }
                                ProofStatus::Unproven(why) => {
                                    if self.strict {
                                        res.errors.push(VerifyError {
                                            code: "E0054",
                                            message: format!(
                                                "Cannot statically prove precondition '{}' for call to '{}' in '{}': {}",
                                                fmt_expr(req_expr), callee, func.name, why
                                            ),
                                            span: expr.span,
                                            hint: Some(format!(
                                                "Prove `{}` with an `if` guard or caller `requires` clause.",
                                                fmt_expr(&inst)
                                            )),
                                            fn_name: func.name.clone(),
                                            obligation: fmt_expr(&inst),
                                        });
                                    } else {
                                        res.obligations_runtime_checked += 1;
                                    }
                                }
                            }
                        }
                    }
                } else if func.is_total && !is_pure_total_builtin(callee) {
                    res.errors.push(VerifyError {
                        code: "E0056",
                        message: format!(
                            "Total function '{}' cannot call impure/unverified builtin '{}'",
                            func.name, callee
                        ),
                        span: expr.span,
                        hint: Some("Restrict total functions to pure operations, total helpers, or `trusted external define`.".to_string()),
                        fn_name: func.name.clone(),
                        obligation: format!("callee '{}' is total", callee),
                    });
                }
            }
            ExprNode::UnaryNot(i)
            | ExprNode::UnaryNeg(i)
            | ExprNode::Borrow(i)
            | ExprNode::MutBorrow(i)
            | ExprNode::Receive(i)
            | ExprNode::FieldAccess(i, _)
            | ExprNode::TryExpr(i)
            | ExprNode::Await(i)
            | ExprNode::Old(i) => self.verify_expr(func, i, env, fn_decreases, scc_of, in_cycle, in_ghost_ctx, res),
            ExprNode::MethodCall(o, _, args) => {
                self.verify_expr(func, o, env, fn_decreases, scc_of, in_cycle, in_ghost_ctx, res);
                for a in args { self.verify_expr(func, a, env, fn_decreases, scc_of, in_cycle, in_ghost_ctx, res); }
            }
            ExprNode::StructCreate(_, fs) => {
                for (_, v) in fs { self.verify_expr(func, v, env, fn_decreases, scc_of, in_cycle, in_ghost_ctx, res); }
            }
            ExprNode::EnumCreate(_, _, args) | ExprNode::ListLiteral(args) => {
                for a in args { self.verify_expr(func, a, env, fn_decreases, scc_of, in_cycle, in_ghost_ctx, res); }
            }
            ExprNode::MapLiteral(es) => {
                for (k, v) in es {
                    self.verify_expr(func, k, env, fn_decreases, scc_of, in_cycle, in_ghost_ctx, res);
                    self.verify_expr(func, v, env, fn_decreases, scc_of, in_cycle, in_ghost_ctx, res);
                }
            }
            ExprNode::Hole(_) if func.is_total => {
                res.errors.push(VerifyError {
                    code: "E0056",
                    message: format!("Total function '{}' cannot contain an unresolved hole (`?`)", func.name),
                    span: expr.span,
                    hint: Some("Fill in the hole before compiling.".to_string()),
                    fn_name: func.name.clone(),
                    obligation: "no holes in total function".to_string(),
                });
            }
            _ => {}
        }
    }
}

/// Tarjan's Strongly Connected Components over MIR direct call graph.
/// Returns `(node -> scc_id, nodes participating in a recursive cycle)`.
fn compute_call_sccs(mir: &MirModule) -> (HashMap<String, usize>, HashSet<String>) {
    let mut adj: HashMap<String, Vec<String>> = HashMap::new();
    for f in &mir.functions {
        adj.insert(f.name.clone(), f.direct_callees.iter().cloned().collect());
    }
    let nodes: Vec<String> = adj.keys().cloned().collect();
    let mut index = 0usize;
    let mut indices: HashMap<String, usize> = HashMap::new();
    let mut lowlink: HashMap<String, usize> = HashMap::new();
    let mut stack: Vec<String> = Vec::new();
    let mut on_stack: HashSet<String> = HashSet::new();
    let mut scc_of: HashMap<String, usize> = HashMap::new();
    let mut in_cycle: HashSet<String> = HashSet::new();
    let mut scc_id = 0usize;

    #[allow(clippy::too_many_arguments)]
    fn strongconnect(
        v: &str,
        adj: &HashMap<String, Vec<String>>,
        index: &mut usize,
        indices: &mut HashMap<String, usize>,
        lowlink: &mut HashMap<String, usize>,
        stack: &mut Vec<String>,
        on_stack: &mut HashSet<String>,
        scc_of: &mut HashMap<String, usize>,
        in_cycle: &mut HashSet<String>,
        scc_id: &mut usize,
    ) {
        indices.insert(v.to_string(), *index);
        lowlink.insert(v.to_string(), *index);
        *index += 1;
        stack.push(v.to_string());
        on_stack.insert(v.to_string());

        if let Some(neighbors) = adj.get(v) {
            for w in neighbors {
                if !adj.contains_key(w) {
                    continue;
                }
                if !indices.contains_key(w) {
                    strongconnect(w, adj, index, indices, lowlink, stack, on_stack, scc_of, in_cycle, scc_id);
                    let lw = lowlink[w];
                    if lw < lowlink[v] {
                        lowlink.insert(v.to_string(), lw);
                    }
                } else if on_stack.contains(w) {
                    let iw = indices[w];
                    if iw < lowlink[v] {
                        lowlink.insert(v.to_string(), iw);
                    }
                }
            }
        }

        if lowlink[v] == indices[v] {
            let mut comp = Vec::new();
            while let Some(w) = stack.pop() {
                on_stack.remove(&w);
                scc_of.insert(w.clone(), *scc_id);
                comp.push(w.clone());
                if w == v {
                    break;
                }
            }
            if comp.len() > 1 {
                for m in &comp {
                    in_cycle.insert(m.clone());
                }
            } else if comp.len() == 1 {
                let single = &comp[0];
                if adj.get(single).is_some_and(|ns| ns.contains(single)) {
                    in_cycle.insert(single.clone());
                }
            }
            *scc_id += 1;
        }
    }

    for v in &nodes {
        if !indices.contains_key(v) {
            strongconnect(
                v,
                &adj,
                &mut index,
                &mut indices,
                &mut lowlink,
                &mut stack,
                &mut on_stack,
                &mut scc_of,
                &mut in_cycle,
                &mut scc_id,
            );
        }
    }
    (scc_of, in_cycle)
}

fn expr_mentions_ident(expr: &Expr, name: &str) -> bool {
    match &expr.node {
        ExprNode::Identifier(n) => n == name,
        ExprNode::Binary(l, _, r) | ExprNode::Comparison(l, _, r) | ExprNode::Logical(l, _, r) => {
            expr_mentions_ident(l, name) || expr_mentions_ident(r, name)
        }
        ExprNode::Call(_, args) | ExprNode::EnumCreate(_, _, args) | ExprNode::ListLiteral(args) => {
            args.iter().any(|a| expr_mentions_ident(a, name))
        }
        ExprNode::MethodCall(o, _, args) => {
            expr_mentions_ident(o, name) || args.iter().any(|a| expr_mentions_ident(a, name))
        }
        ExprNode::UnaryNot(i)
        | ExprNode::UnaryNeg(i)
        | ExprNode::FieldAccess(i, _)
        | ExprNode::Old(i)
        | ExprNode::Borrow(i)
        | ExprNode::MutBorrow(i)
        | ExprNode::Await(i)
        | ExprNode::TryExpr(i) => expr_mentions_ident(i, name),
        ExprNode::ForAll { var, domain, body } | ExprNode::Exists { var, domain, body } => {
            let dom_hit = match domain {
                QuantDomain::Range(lo, hi) => expr_mentions_ident(lo, name) || expr_mentions_ident(hi, name),
                QuantDomain::List(xs) => expr_mentions_ident(xs, name),
            };
            dom_hit || (var != name && expr_mentions_ident(body, name))
        }
        _ => false,
    }
}

fn replace_subexpr(expr: &Expr, target: &Expr, repl: &Expr) -> Expr {
    if expr_alpha_eq(expr, target) {
        return repl.clone();
    }
    let node = match &expr.node {
        ExprNode::Binary(l, op, r) => ExprNode::Binary(
            Box::new(replace_subexpr(l, target, repl)),
            *op,
            Box::new(replace_subexpr(r, target, repl)),
        ),
        ExprNode::Comparison(l, op, r) => ExprNode::Comparison(
            Box::new(replace_subexpr(l, target, repl)),
            *op,
            Box::new(replace_subexpr(r, target, repl)),
        ),
        ExprNode::Logical(l, op, r) => ExprNode::Logical(
            Box::new(replace_subexpr(l, target, repl)),
            *op,
            Box::new(replace_subexpr(r, target, repl)),
        ),
        ExprNode::Call(f, args) => ExprNode::Call(
            f.clone(),
            args.iter().map(|a| replace_subexpr(a, target, repl)).collect(),
        ),
        ExprNode::UnaryNot(i) => ExprNode::UnaryNot(Box::new(replace_subexpr(i, target, repl))),
        ExprNode::UnaryNeg(i) => ExprNode::UnaryNeg(Box::new(replace_subexpr(i, target, repl))),
        other => other.clone(),
    };
    Expr::with_span(node, expr.span)
}

fn collect_get_list_calls(expr: &Expr, out: &mut Vec<(Expr, Expr)>) {
    match &expr.node {
        ExprNode::Call(f, args) if f == "get_list" && args.len() == 2 => {
            out.push((args[0].clone(), args[1].clone()));
        }
        ExprNode::Binary(l, _, r) | ExprNode::Comparison(l, _, r) | ExprNode::Logical(l, _, r) => {
            collect_get_list_calls(l, out);
            collect_get_list_calls(r, out);
        }
        ExprNode::Call(_, args) => {
            for a in args {
                collect_get_list_calls(a, out);
            }
        }
        ExprNode::UnaryNot(i) | ExprNode::UnaryNeg(i) => collect_get_list_calls(i, out),
        _ => {}
    }
}

fn collect_mutated_vars(stmts: &[Stmt], out: &mut HashSet<String>) {
    for s in stmts {
        match &s.node {
            StmtNode::Set(n, _, _) => { out.insert(n.clone()); }
            StmtNode::FieldSet(o, f, _) => {
                if let Some(ok) = FactEnv::key_of(o) {
                    out.insert(format!("{}.{}", ok, f));
                }
            }
            StmtNode::If(_, tb, eb) => {
                collect_mutated_vars(tb, out);
                if let Some(e) = eb { collect_mutated_vars(e, out); }
            }
            StmtNode::RepeatWhile(_, b) | StmtNode::ForEach(_, _, b) => collect_mutated_vars(b, out),
            StmtNode::Match(_, arms) => {
                for (_, _, b) in arms { collect_mutated_vars(b, out); }
            }
            _ => {}
        }
    }
}

/// Returns true iff every assignment to `var` in `stmts` adds a positive constant (`var = var + k`, k > 0).
fn is_var_only_incremented(stmts: &[Stmt], var: &str) -> bool {
    let mut saw_assign = false;
    fn walk(stmts: &[Stmt], var: &str, saw: &mut bool) -> bool {
        for s in stmts {
            match &s.node {
                StmtNode::Set(n, e, _) if n == var => {
                    *saw = true;
                    let ok = match &e.node {
                        ExprNode::Binary(l, Op::Add, r) => {
                            matches!((&l.node, &r.node), (ExprNode::Identifier(x), ExprNode::Integer(k)) if x == var && *k > 0)
                                || matches!((&l.node, &r.node), (ExprNode::Integer(k), ExprNode::Identifier(x)) if x == var && *k > 0)
                        }
                        _ => false,
                    };
                    if !ok { return false; }
                }
                StmtNode::If(_, tb, eb) => {
                    if !walk(tb, var, saw) { return false; }
                    if let Some(e) = eb { if !walk(e, var, saw) { return false; } }
                }
                StmtNode::RepeatWhile(_, b) | StmtNode::ForEach(_, _, b) => {
                    if !walk(b, var, saw) { return false; }
                }
                StmtNode::Match(_, arms) => {
                    for (_, _, b) in arms {
                        if !walk(b, var, saw) { return false; }
                    }
                }
                _ => {}
            }
        }
        true
    }
    walk(stmts, var, &mut saw_assign) && saw_assign
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diagnostics::{render_json_diagnostics, JsonDiagItem};
    use crate::lexer::Lexer;
    use crate::parser::Parser;
    use crate::type_check::TypeChecker;

    fn parse_src(src: &str) -> Program {
        let mut lexer = Lexer::new(src);
        let tokens = lexer.tokenize().expect("lex");
        let mut parser = Parser::new(tokens);
        parser.parse_program().expect("parse")
    }

    #[test]
    fn test_verifier_proves_prose_contracts_bounds_and_div() {
        let src = r#"Total to sum_list with xs as List of Int returning Int:
    It requires that length_list(xs) >= 1.
    It guarantees that the result >= 0.
    Set total to 0.
    Set i to 0.
    While i < length_list(xs):
        Maintaining i >= 0.
        Maintaining total >= 0.
        Decreasing length_list(xs) - i.
        Set v to get_list(xs and i).
        If v > 0:
            Set total to total + v.
        Set i to i + 1.
    Return total.

To safe_div with a as Int and b as Int returning Int:
    It requires that b > 0.
    It guarantees that the result >= 0.
    If a >= 0:
        Return a / b.
    Return 0.

To inc_pos with x as Int returning Int:
    It requires that x >= 0.
    It guarantees that the result >= the old x.
    Return x + 1.

To main:
    Set nums to [10, 20, 30].
    Say sum_list(nums).
    Say safe_div(42 and 7).
    Say inc_pos(5).
    Return 0.
"#;
        let prog = parse_src(src);
        let mir = MirModule::lower_program(&prog);
        let tmp = std::env::temp_dir().join(format!("ep_ver_ok_{}", std::process::id()));
        let verifier = ContractVerifier::new(&prog, true, &tmp, false);
        let res = verifier.verify_program(&prog, &mir);
        assert!(res.errors.is_empty(), "unexpected errors: {:?}", res.errors);
        assert!(!res.proven_bounds_spans.is_empty(), "expected bounds check elision");
        assert!(!res.proven_div_spans.is_empty(), "expected div check elision");
        assert!(!res.proven_contract_spans.is_empty(), "expected contract elision");
    }

    #[test]
    fn test_verifier_refutes_bad_requires_and_old_ensures() {
        let bad_req = r#"To need_pos with x as Int returning Int:
    It requires that x > 0.
    Return x.
To main:
    Say need_pos(0).
    Return 0.
"#;
        let p1 = parse_src(bad_req);
        let m1 = MirModule::lower_program(&p1);
        let tmp = std::env::temp_dir();
        let r1 = ContractVerifier::new(&p1, false, &tmp, false).verify_program(&p1, &m1);
        assert!(r1.errors.iter().any(|e| e.code == "E0051"), "expected E0051: {:?}", r1.errors);

        let bad_ens = r#"To shrink with x as Int returning Int:
    It requires that x >= 10.
    It guarantees that the result >= the old x.
    Set x to x - 5.
    Return x.
To main:
    Return 0.
"#;
        let p2 = parse_src(bad_ens);
        let m2 = MirModule::lower_program(&p2);
        let r2 = ContractVerifier::new(&p2, false, &tmp, false).verify_program(&p2, &m2);
        assert!(r2.errors.iter().any(|e| e.code == "E0052"), "expected E0052: {:?}", r2.errors);
    }

    #[test]
    fn test_verifier_totality_and_trusted_ffi() {
        let untrusted = r#"external define c_untrusted with x as Int returning Int
Total to caller with x as Int returning Int:
    Return c_untrusted(x).
"#;
        let p1 = parse_src(untrusted);
        let m1 = MirModule::lower_program(&p1);
        let tmp = std::env::temp_dir();
        let r1 = ContractVerifier::new(&p1, true, &tmp, false).verify_program(&p1, &m1);
        assert!(r1.errors.iter().any(|e| e.code == "E0056"), "expected E0056: {:?}", r1.errors);

        let trusted = r#"trusted external define c_pos with x as Int returning Int:
    requires x >= 0
    ensures result >= 1
Total to caller with x as Int returning Int:
    It requires that x >= 0.
    Set d to c_pos(x).
    Return 100 / d.
"#;
        let p2 = parse_src(trusted);
        let m2 = MirModule::lower_program(&p2);
        let r2 = ContractVerifier::new(&p2, true, &tmp, false).verify_program(&p2, &m2);
        assert!(r2.errors.is_empty(), "trusted external with ensures >= 1 must verify: {:?}", r2.errors);
        assert!(!r2.proven_div_spans.is_empty());
    }

    #[test]
    fn test_opaque_cache_hit_and_invalidation() {
        let base = std::env::temp_dir().join(format!("ep_ver_cache_sound_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);

        let v1 = r#"Total to helper with n as Int returning Int:
    It requires that n >= 0.
    It guarantees that the result >= 1.
    Return n + 1.

Total to caller with x as Int returning Int:
    It requires that x >= 0.
    Set h to helper(x).
    Return 100 / h.
"#;
        let p1 = parse_src(v1);
        let m1 = MirModule::lower_program(&p1);
        let r1 = ContractVerifier::new(&p1, true, &base, true).verify_program(&p1, &m1);
        assert!(r1.errors.is_empty());
        assert_eq!(r1.cache_hits, 0);

        // Edit helper body WITHOUT changing its contract -> caller MUST hit cache!
        let v2 = r#"Total to helper with n as Int returning Int:
    It requires that n >= 0.
    It guarantees that the result >= 1.
    Return n + 2.

Total to caller with x as Int returning Int:
    It requires that x >= 0.
    Set h to helper(x).
    Return 100 / h.
"#;
        let p2 = parse_src(v2);
        let m2 = MirModule::lower_program(&p2);
        let r2 = ContractVerifier::new(&p2, true, &base, true).verify_program(&p2, &m2);
        assert!(r2.errors.is_empty());
        assert_eq!(r2.cache_hits, 1, "caller must hit cache when callee body changes but contract stays identical");

        // Weaken helper contract from >= 1 to >= 0 -> caller MUST invalidate cache and fail E0056!
        let v3 = r#"Total to helper with n as Int returning Int:
    It requires that n >= 0.
    It guarantees that the result >= 0.
    Return n.

Total to caller with x as Int returning Int:
    It requires that x >= 0.
    Set h to helper(x).
    Return 100 / h.
"#;
        let p3 = parse_src(v3);
        let m3 = MirModule::lower_program(&p3);
        let r3 = ContractVerifier::new(&p3, true, &base, true).verify_program(&p3, &m3);
        assert_eq!(r3.cache_hits, 0, "weakening callee ensures must invalidate caller cache");
        assert!(r3.errors.iter().any(|e| e.code == "E0056"), "expected E0056 after contract weakening: {:?}", r3.errors);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn test_typed_holes_and_json_diagnostics() {
        let src = r#"To compute with n as Int returning Int:
    It requires that n > 0.
    It guarantees that the result > 0.
    Set x to todo("implement formula").
    Return x.
"#;
        let prog = parse_src(src);
        let mut tc = TypeChecker::new();
        let _ = tc.check_program(&prog);
        assert_eq!(tc.holes.len(), 1);
        assert_eq!(tc.holes[0].hint.as_deref(), Some("implement formula"));
        assert!(!tc.holes[0].contracts.is_empty());

        let item = JsonDiagItem {
            severity: "error",
            code: "E0050".to_string(),
            phase: "hole",
            message: "unresolved hole".to_string(),
            file: "hole.ep".to_string(),
            line: tc.holes[0].span.line,
            col: tc.holes[0].span.col,
            hint: tc.holes[0].hint.clone(),
            fn_name: Some(tc.holes[0].fn_name.clone()),
            obligation: None,
        };
        let json = render_json_diagnostics("hole.ep", false, &[item], &tc.holes, None);
        assert!(json.contains("\"schema_version\": 1"));
        assert!(json.contains("\"code\":\"E0050\""));
        assert!(json.contains("\"implement formula\""));
    }

    #[test]
    fn test_binary_search_full_inductive_and_termination_proof() {
        let src = r#"Total to bsearch with xs as List of Int and target as Int returning Int:
    It requires that length_list(xs) >= 1.
    Set lo to 0.
    Set hi to length_list(xs).
    While lo < hi:
        Maintaining 0 <= lo and lo <= hi and hi <= length_list(xs).
        Decreasing hi - lo.
        Set mid to lo + (hi - lo) / 2.
        Set v to get_list(xs and mid).
        If v == target:
            Return mid.
        If v < target:
            Set lo to mid + 1.
        Else:
            Set hi to mid.
    Return -1.
"#;
        let prog = parse_src(src);
        let mir = MirModule::lower_program(&prog);
        let tmp = std::env::temp_dir();
        let res = ContractVerifier::new(&prog, true, &tmp, false)
            .with_options(SmtMode::Off, false, true)
            .verify_program(&prog, &mir);
        assert!(res.errors.is_empty(), "binary search must verify cleanly: {:?}", res.errors);
        assert!(!res.proven_bounds_spans.is_empty(), "get_list(xs, mid) bounds check must be elided");
        assert!(res.kernel_checked_count >= 3, "expected ProofKernel certificates, got {}", res.kernel_checked_count);
    }

    #[test]
    fn test_inductive_loop_invariant_refutes_broken_body() {
        let src = r#"Total to bad_loop with n as Int returning Int:
    It requires that n >= 0.
    Set acc to 0.
    Set i to n.
    While i > 0:
        Maintaining acc >= 0.
        Maintaining i >= 0.
        Decreasing i.
        Set acc to acc - 1.
        Set i to i - 1.
    Return acc.
"#;
        let prog = parse_src(src);
        let mir = MirModule::lower_program(&prog);
        let tmp = std::env::temp_dir();
        let res = ContractVerifier::new(&prog, true, &tmp, false).verify_program(&prog, &mir);
        assert!(
            res.errors.iter().any(|e| e.code == "E0053" || e.code == "E0054"),
            "broken loop invariant preservation must be rejected: {:?}",
            res.errors
        );
    }

    #[test]
    fn test_mutual_recursion_termination_tarjan_scc() {
        let good = r#"Total to is_even with n as Int returning Int:
    It requires that n >= 0.
    Decreasing n.
    If n == 0:
        Return 1.
    Return is_odd(n - 1).

Total to is_odd with n as Int returning Int:
    It requires that n >= 0.
    Decreasing n.
    If n == 0:
        Return 0.
    Return is_even(n - 1).
"#;
        let p_ok = parse_src(good);
        let m_ok = MirModule::lower_program(&p_ok);
        let tmp = std::env::temp_dir();
        let r_ok = ContractVerifier::new(&p_ok, true, &tmp, false)
            .with_options(SmtMode::Off, false, true)
            .verify_program(&p_ok, &m_ok);
        assert!(r_ok.errors.is_empty(), "mutually recursive even/odd must verify: {:?}", r_ok.errors);
        assert!(r_ok.certificates.iter().any(|c| c.kind == "recursive_decreases"));

        let bad = r#"Total to ping with n as Int returning Int:
    It requires that n >= 0.
    Decreasing n.
    If n == 0:
        Return 0.
    Return pong(n).

Total to pong with n as Int returning Int:
    It requires that n >= 0.
    Decreasing n.
    Return ping(n).
"#;
        let p_bad = parse_src(bad);
        let m_bad = MirModule::lower_program(&p_bad);
        let r_bad = ContractVerifier::new(&p_bad, true, &tmp, false).verify_program(&p_bad, &m_bad);
        assert!(
            r_bad.errors.iter().any(|e| e.code == "E0055"),
            "non-decreasing mutual recursion cycle must fail E0055: {:?}",
            r_bad.errors
        );
    }

    #[test]
    fn test_quantifier_instantiation_and_ghost_lemma() {
        let src = r#"Lemma to positive_sum_lemma with a as Int and b as Int returning Int:
    It requires that a >= 1.
    It requires that b >= 1.
    It guarantees that a + b >= 2.
    Return 0.

Total to safe_recip with xs as List of Int and i as Int returning Int:
    It requires that i >= 0 and i < length_list(xs).
    It requires that every item v in xs satisfies v > 0.
    Set x to get_list(xs and i).
    By positive_sum_lemma(x and x).
    Assert that x + x >= 2.
    Return 100 / x.
"#;
        let prog = parse_src(src);
        let mir = MirModule::lower_program(&prog);
        let tmp = std::env::temp_dir();
        let res = ContractVerifier::new(&prog, true, &tmp, false)
            .with_options(SmtMode::Off, false, true)
            .verify_program(&prog, &mir);
        assert!(res.errors.is_empty(), "quantifier + ghost lemma must verify: {:?}", res.errors);
        assert!(!res.proven_div_spans.is_empty(), "100 / x div check must be elided via forall v in xs: v > 0");
        assert!(res.certificates.iter().any(|c| c.kind == "lemma"));
    }

    #[test]
    fn test_ghost_function_call_rejected_in_runtime_code() {
        let src = r#"Ghost to spec_helper with x as Int returning Int:
    Return x + 1.

To main:
    Set y to spec_helper(5).
    Return y.
"#;
        let prog = parse_src(src);
        let mir = MirModule::lower_program(&prog);
        let tmp = std::env::temp_dir();
        let res = ContractVerifier::new(&prog, false, &tmp, false).verify_program(&prog, &mir);
        assert!(
            res.errors.iter().any(|e| e.code == "E0056"),
            "calling ghost function from runtime code must fail E0056: {:?}",
            res.errors
        );
    }

    #[test]
    fn test_nonlinear_squares_and_monotonicity() {
        let src = r#"Total to sq_nonneg with x as Int returning Int:
    It guarantees that the result >= 0.
    Assert that x * x >= 0.
    Assert that x * x + 1 > 0.
    Return x * x.

Total to mul_mono with a as Int and b as Int and c as Int returning Int:
    It requires that a <= b.
    It requires that c >= 0.
    Assert that a * c <= b * c.
    Return b * c - a * c.
"#;
        let prog = parse_src(src);
        let mir = MirModule::lower_program(&prog);
        let tmp = std::env::temp_dir();
        let res = ContractVerifier::new(&prog, true, &tmp, false)
            .with_options(SmtMode::Off, false, true)
            .verify_program(&prog, &mir);
        assert!(res.errors.is_empty(), "NIA squares & monotonicity must verify: {:?}", res.errors);
        assert!(res.certificates.iter().all(|c| c.kernel_verified));
    }

    #[test]
    fn test_signed_64bit_overflow_verification() {
        let good = r#"Total to safe_mul with a as Int and b as Int returning Int:
    It requires that a >= -1000 and a <= 1000.
    It requires that b >= -1000 and b <= 1000.
    Return a * b + 1.
"#;
        let p_ok = parse_src(good);
        let m_ok = MirModule::lower_program(&p_ok);
        let tmp = std::env::temp_dir();
        let r_ok = ContractVerifier::new(&p_ok, true, &tmp, false)
            .with_options(SmtMode::Off, false, true)
            .with_strict_options(true, false)
            .verify_program(&p_ok, &m_ok);
        assert!(r_ok.errors.is_empty(), "bounded i64 arithmetic must prove overflow-free: {:?}", r_ok.errors);
        assert!(r_ok.certificates.iter().filter(|c| c.kind == "no_overflow_64").count() >= 2);
        assert!(r_ok.certificates.iter().all(|c| c.kernel_verified));

        let bad = r#"To boom returning Int:
    Return 9223372036854775807 + 1.
"#;
        let p_bad = parse_src(bad);
        let m_bad = MirModule::lower_program(&p_bad);
        let r_bad = ContractVerifier::new(&p_bad, true, &tmp, false)
            .with_strict_options(true, false)
            .verify_program(&p_bad, &m_bad);
        assert!(
            r_bad.errors.iter().any(|e| e.code == "E0057"),
            "guaranteed i64 overflow must emit E0057: {:?}",
            r_bad.errors
        );
    }

    #[test]
    fn test_structural_induction_on_recursive_enum() {
        let src = r#"define choice Tree:
    variant Leaf with v as Int
    variant Node with left as Tree and right as Tree

Total to tree_size with t as Tree returning Int:
    It guarantees that the result >= 1.
    check t:
        if Leaf with v:
            return 1
        if Node with left and right:
            set l to tree_size(left)
            set r to tree_size(right)
            return 1 + l + r
    return 1
"#;
        let prog = parse_src(src);
        let mir = MirModule::lower_program(&prog);
        let tmp = std::env::temp_dir();
        let res = ContractVerifier::new(&prog, true, &tmp, false)
            .with_options(SmtMode::Off, false, true)
            .verify_program(&prog, &mir);
        assert!(res.errors.is_empty(), "structural recursion over Tree must verify without numeric decreases: {:?}", res.errors);
        assert!(res.certificates.iter().any(|c| c.kind == "structural_induction"));
    }

    #[test]
    fn test_mutable_list_framing_and_float_intervals_and_no_axioms() {
        let src = r#"Total to update_positive with xs as List of Int returning Int:
    It requires that length_list(xs) >= 1.
    It requires that for every v in xs satisfies v > 0.
    set _ to set_list(xs and 0 and 42)
    set _ to append_list(xs and 99)
    set h to get_list(xs and 0)
    return 100 / h

Total to safe_float_ratio with a as Float and b as Float returning Float:
    It requires that a >= 0.0 and a <= 100.0.
    It requires that b >= 1.0 and b <= 10.0.
    It guarantees that the result >= 0.0.
    Return a / b.
"#;
        let prog = parse_src(src);
        let mir = MirModule::lower_program(&prog);
        let tmp = std::env::temp_dir();
        let res = ContractVerifier::new(&prog, true, &tmp, false)
            .with_options(SmtMode::Off, false, true)
            .with_strict_options(false, true)
            .verify_program(&prog, &mir);
        assert!(res.errors.is_empty(), "frame-preserving list mutations & float intervals must verify: {:?}", res.errors);
        assert!(res.certificates.iter().any(|c| c.kind == "frame_preservation"));
        assert!(res.certificates.iter().all(|c| c.kernel_verified));

        let axiom_src = r#"Lemma to magic with x as Int:
    It guarantees that x > 0.
To main:
    Return 0.
"#;
        let pa = parse_src(axiom_src);
        let ma = MirModule::lower_program(&pa);
        let ra = ContractVerifier::new(&pa, true, &tmp, false)
            .with_strict_options(false, true)
            .verify_program(&pa, &ma);
        assert!(ra.errors.iter().any(|e| e.code == "E0056"), "--no-axioms must reject body-less Lemma: {:?}", ra.errors);
    }
}
