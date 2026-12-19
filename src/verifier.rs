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
    CompOp, Expr, ExprNode, Function, LogicalOp, Op, Program, Span, Stmt, StmtNode,
};
use crate::mir::{fmt_expr, MirModule};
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
    /// Spans `(line, col)` of `requires`/`ensures`/`invariant` statically proven.
    pub proven_contract_spans: HashSet<(usize, usize)>,
    /// Spans `(line, col)` of `/` or `%` proven statically non-zero.
    pub proven_div_spans: HashSet<(usize, usize)>,
    pub functions_verified: usize,
    pub cache_hits: usize,
    pub obligations_proven: usize,
    pub obligations_runtime_checked: usize,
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

#[derive(Debug, Clone, Default)]
struct FactEnv {
    intervals: HashMap<String, Interval>,
    /// Symbolic relational facts: `(lhs_key, op, rhs_key)`
    /// Keys are canonical expression strings (`x`, `acc.balance`, `len(xs)`, `old(acc.balance)`).
    relations: HashSet<(String, &'static str, String)>,
    /// Known list lengths: `list_key -> Interval`
    list_lens: HashMap<String, Interval>,
    /// Symbolic alias / equality bindings: `var -> canonical expr` (e.g. `result -> old(bal) - amt`)
    expr_defs: HashMap<String, Expr>,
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
                    Op::Mul => Interval::mul(a, b),
                    Op::Div => Interval::div(a, b),
                    Op::Mod => Interval::rem(a, b),
                }
            }
            _ => Interval::top(),
        }
    }

    fn invalidate_key(&mut self, key: &str) {
        self.intervals.remove(key);
        self.expr_defs.remove(key);
        let prefix = format!("{}.", key);
        self.intervals.retain(|k, _| k != key && !k.starts_with(&prefix));
        self.relations.retain(|(l, _, r)| {
            l != key && r != key && !l.starts_with(&prefix) && !r.starts_with(&prefix)
        });
    }

    fn assume(&mut self, cond: &Expr) {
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
                            if lv.is_definitely_zero() { entry.non_zero = true; }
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
        match &cond.node {
            ExprNode::BoolLiteral(true) => ProofStatus::Proven,
            ExprNode::BoolLiteral(false) => ProofStatus::Violated("condition is always false".to_string()),
            ExprNode::Integer(n) => {
                if *n != 0 { ProofStatus::Proven } else { ProofStatus::Violated("condition is 0 (false)".to_string()) }
            }
            ExprNode::Logical(l, LogicalOp::And, r) => {
                match (self.check(l), self.check(r)) {
                    (ProofStatus::Violated(m), _) | (_, ProofStatus::Violated(m)) => ProofStatus::Violated(m),
                    (ProofStatus::Proven, ProofStatus::Proven) => ProofStatus::Proven,
                    (ProofStatus::Unproven(m), _) | (_, ProofStatus::Unproven(m)) => ProofStatus::Unproven(m),
                }
            }
            ExprNode::Logical(l, LogicalOp::Or, r) => {
                match (self.check(l), self.check(r)) {
                    (ProofStatus::Proven, _) | (_, ProofStatus::Proven) => ProofStatus::Proven,
                    (ProofStatus::Violated(m1), ProofStatus::Violated(m2)) => {
                        ProofStatus::Violated(format!("both sides false ({}; {})", m1, m2))
                    }
                    (ProofStatus::Unproven(m), _) | (_, ProofStatus::Unproven(m)) => ProofStatus::Unproven(m),
                }
            }
            ExprNode::UnaryNot(inner) => {
                if let Some(neg) = negate_expr(inner) {
                    self.check(&neg)
                } else {
                    match self.check(inner) {
                        ProofStatus::Proven => ProofStatus::Violated(format!("negation of proven truth '{}'", fmt_expr(inner))),
                        ProofStatus::Violated(_) => ProofStatus::Proven,
                        ProofStatus::Unproven(m) => ProofStatus::Unproven(m),
                    }
                }
            }
            ExprNode::Comparison(l, op, r) => self.check_comp(l, *op, r),
            _ => ProofStatus::Unproven(format!("cannot statically decide '{}'", fmt_expr(cond))),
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
        let mut out = Self::default();
        for (k, &va) in &a.intervals {
            if let Some(&vb) = b.intervals.get(k) {
                out.intervals.insert(k.clone(), Interval::join(va, vb));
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
        out
    }

    /// Check whether `0 <= idx < len(list)` is statically guaranteed in this environment.
    fn is_index_in_bounds(&self, list_expr: &Expr, idx_expr: &Expr) -> bool {
        let idx_iv = self.eval_interval(idx_expr);
        let non_neg = idx_iv.min.is_some_and(|m| m >= 0);
        if !non_neg {
            return false;
        }
        let Some(list_key) = Self::key_of(list_expr) else {
            return false;
        };
        let len_key = format!("len({})", list_key);
        // Case 1: Symbolic `idx < len(list)`
        if let Some(idx_key) = Self::key_of(idx_expr) {
            if self.relations.contains(&(idx_key.clone(), "<", len_key.clone()))
                || self.relations.contains(&(len_key.clone(), ">", idx_key))
            {
                return true;
            }
        }
        // Case 2: Interval `idx.max < list_len.min`
        if let Some(imax) = idx_iv.max {
            let len_iv = self
                .list_lens
                .get(&list_key)
                .copied()
                .or_else(|| self.intervals.get(&len_key).copied());
            if let Some(liv) = len_iv {
                if liv.min.is_some_and(|lmin| imax < lmin) {
                    return true;
                }
            }
        }
        false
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
    is_total: bool,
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
    contracts: HashMap<String, CalleeContract>,
    cache: VerificationCache,
}

impl ContractVerifier {
    pub fn new(program: &Program, strict: bool, cache_base: &Path, use_cache: bool) -> Self {
        let mut contracts = HashMap::new();
        for f in &program.functions {
            let mut reqs = Vec::new();
            let mut enss = Vec::new();
            for s in &f.body {
                match &s.node {
                    StmtNode::Requires(e) => reqs.push((e.clone(), s.span)),
                    StmtNode::Ensures(e) => enss.push((e.clone(), s.span)),
                    _ => {}
                }
            }
            contracts.insert(
                f.name.clone(),
                CalleeContract {
                    params: f.params.iter().map(|(p, _, _)| p.clone()).collect(),
                    requires: reqs,
                    ensures: enss,
                    is_total: f.is_total,
                    is_external: false,
                    is_trusted: false,
                },
            );
        }
        for md in &program.method_defs {
            let mut reqs = Vec::new();
            let mut enss = Vec::new();
            for s in &md.body {
                match &s.node {
                    StmtNode::Requires(e) => reqs.push((e.clone(), s.span)),
                    StmtNode::Ensures(e) => enss.push((e.clone(), s.span)),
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
                    is_total: md.is_total,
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
                    is_total: ext.is_trusted,
                    is_external: true,
                    is_trusted: ext.is_trusted,
                },
            );
        }
        Self {
            strict,
            contracts,
            cache: VerificationCache::new(cache_base, use_cache),
        }
    }

    pub fn verify_program(&self, program: &Program, mir: &MirModule) -> VerificationResult {
        let mut res = VerificationResult::default();
        let opaque_hashes: BTreeMap<String, String> = collect_opaque_hashes(program);
        let axioms_hash = external_axioms_hash(&program.externals);
        let mir_by_name: HashMap<&str, &crate::mir::MirFunction> =
            mir.functions.iter().map(|f| (f.name.as_str(), f)).collect();

        for func in &program.functions {
            let empty_callees = std::collections::BTreeSet::new();
            let callees = mir_by_name
                .get(func.name.as_str())
                .map(|m| &m.direct_callees)
                .unwrap_or(&empty_callees);
            let cache_key =
                compute_function_cache_key(func, self.strict, callees, &opaque_hashes, &axioms_hash);
            if let Some(cached) = self.cache.lookup(&cache_key) {
                res.cache_hits += 1;
                res.functions_verified += 1;
                res.proven_bounds_spans.extend(cached.proven_bounds_spans);
                res.proven_contract_spans.extend(cached.proven_contract_spans);
                res.proven_div_spans.extend(cached.proven_div_spans);
                continue;
            }

            let mut fn_res = VerificationResult::default();
            self.verify_function(func, &mut fn_res);
            res.functions_verified += 1;
            res.obligations_proven += fn_res.obligations_proven;
            res.obligations_runtime_checked += fn_res.obligations_runtime_checked;
            if fn_res.errors.is_empty() {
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
        }

        for md in &program.method_defs {
            let mut params = vec![("self".to_string(), false, None)];
            params.extend(md.params.clone());
            let synth = Function {
                name: format!("{}_{}", md.struct_name, md.name),
                type_params: Vec::new(),
                params,
                return_type: md.return_type.clone(),
                body: md.body.clone(),
                is_async: false,
                is_private: false,
                is_total: md.is_total,
                doc_comment: None,
            };
            let mut fn_res = VerificationResult::default();
            self.verify_function(&synth, &mut fn_res);
            res.functions_verified += 1;
            res.obligations_proven += fn_res.obligations_proven;
            res.obligations_runtime_checked += fn_res.obligations_runtime_checked;
            res.errors.extend(fn_res.errors);
            res.warnings.extend(fn_res.warnings);
            res.proven_bounds_spans.extend(fn_res.proven_bounds_spans);
            res.proven_contract_spans.extend(fn_res.proven_contract_spans);
            res.proven_div_spans.extend(fn_res.proven_div_spans);
        }

        res
    }

    fn verify_function(&self, func: &Function, res: &mut VerificationResult) {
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
        proven_ensures_all: &mut HashMap<(usize, usize), bool>,
        res: &mut VerificationResult,
    ) {
        for stmt in stmts {
            match &stmt.node {
                StmtNode::Requires(_) | StmtNode::Ensures(_) | StmtNode::Decreases(_) => {}
                StmtNode::Invariant(cond) => {
                    match env.check(cond) {
                        ProofStatus::Proven => {
                            res.obligations_proven += 1;
                            res.proven_contract_spans.insert((stmt.span.line, stmt.span.col));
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
                StmtNode::Set(dst, expr, _) => {
                    self.verify_expr(func, expr, env, fn_decreases, res);
                    let iv = env.eval_interval(expr);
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
                    env.invalidate_key(dst);
                    env.intervals.insert(dst.clone(), iv);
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
                StmtNode::FieldSet(obj, field, val) => {
                    self.verify_expr(func, obj, env, fn_decreases, res);
                    self.verify_expr(func, val, env, fn_decreases, res);
                    if let Some(ok) = FactEnv::key_of(obj) {
                        let fk = format!("{}.{}", ok, field);
                        let iv = env.eval_interval(val);
                        let expanded = env.expand_expr(val, 3);
                        env.invalidate_key(&fk);
                        env.intervals.insert(fk.clone(), iv);
                        env.expr_defs.insert(fk, expanded);
                    }
                }
                StmtNode::Return(ret_expr) => {
                    self.verify_expr(func, ret_expr, env, fn_decreases, res);
                    if !ensures.is_empty() {
                        let mut ret_env = env.clone();
                        let ret_iv = ret_env.eval_interval(ret_expr);
                        let ret_exp = ret_env.expand_expr(ret_expr, 3);
                        ret_env.invalidate_key("result");
                        ret_env.intervals.insert("result".to_string(), ret_iv);
                        ret_env.expr_defs.insert("result".to_string(), ret_exp);
                        if let Some(rk) = FactEnv::key_of(ret_expr) {
                            ret_env.relations.insert(("result".to_string(), "==", rk.clone()));
                            ret_env.relations.insert((rk, "==", "result".to_string()));
                        }
                        for (ens_cond, ens_span) in ensures {
                            match ret_env.check(ens_cond) {
                                ProofStatus::Proven => {
                                    res.obligations_proven += 1;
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
                }
                StmtNode::If(cond, tb, eb) => {
                    self.verify_expr(func, cond, env, fn_decreases, res);
                    let mut then_env = env.clone();
                    then_env.assume(cond);
                    self.verify_stmts(func, tb, &mut then_env, ensures, fn_decreases, proven_ensures_all, res);

                    let mut else_env = env.clone();
                    if let Some(neg) = negate_expr(cond) {
                        else_env.assume(&neg);
                    }
                    if let Some(else_stmts) = eb {
                        self.verify_stmts(func, else_stmts, &mut else_env, ensures, fn_decreases, proven_ensures_all, res);
                    }
                    *env = FactEnv::join(&then_env, &else_env);
                }
                StmtNode::RepeatWhile(cond, body) => {
                    self.verify_expr(func, cond, env, fn_decreases, res);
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

                    // Verify loop invariants hold on ENTRY (base case)
                    for &(inv, isp) in &loop_invs {
                        match env.check(inv) {
                            ProofStatus::Proven => { res.obligations_proven += 1; }
                            ProofStatus::Violated(why) => {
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
                            ProofStatus::Unproven(_) => { res.obligations_runtime_checked += 1; }
                        }
                    }

                    // Drop precise facts on variables mutated by the loop body (sound widening)
                    let mut mutated = HashSet::new();
                    collect_mutated_vars(body, &mut mutated);
                    let mut loop_env = env.clone();
                    for v in &mutated {
                        // Preserve `v >= 0` when monotonically incremented (`v = v + 1`) from a >= 0 entry
                        let prev_iv = loop_env.intervals.get(v).copied();
                        loop_env.invalidate_key(v);
                        if let Some(piv) = prev_iv {
                            if piv.min.is_some_and(|m| m >= 0) && is_var_only_incremented(body, v) {
                                let mut widened = Interval::top();
                                widened.tighten_min(piv.min.unwrap());
                                loop_env.intervals.insert(v.clone(), widened);
                            }
                        }
                    }
                    // Assume loop condition & invariants inside body
                    loop_env.assume(cond);
                    for &(inv, _) in &loop_invs {
                        loop_env.assume(inv);
                    }

                    // Check `decreases` progress in loop body
                    if let Some((dec_expr, dec_span)) = loop_dec {
                        if let Some(dk) = FactEnv::key_of(dec_expr) {
                            if !mutated.contains(&dk) {
                                res.errors.push(VerifyError {
                                    code: "E0055",
                                    message: format!(
                                        "Loop termination measure '{}' is never updated in loop body of '{}'",
                                        fmt_expr(dec_expr), func.name
                                    ),
                                    span: dec_span,
                                    hint: Some(format!("Decrease '{}' on every iteration so the loop terminates.", dk)),
                                    fn_name: func.name.clone(),
                                    obligation: format!("{} strictly decreases", dk),
                                });
                            } else if is_var_only_incremented(body, &dk) {
                                res.errors.push(VerifyError {
                                    code: "E0055",
                                    message: format!(
                                        "Loop termination measure '{}' increases instead of decreasing in '{}'",
                                        fmt_expr(dec_expr), func.name
                                    ),
                                    span: dec_span,
                                    hint: Some(format!("Use a decreasing measure (e.g. `limit - {}`).", dk)),
                                    fn_name: func.name.clone(),
                                    obligation: format!("{} strictly decreases", dk),
                                });
                            } else {
                                res.obligations_proven += 1;
                            }
                        }
                    }

                    // Verify non-contract body statements
                    let body_non_inv: Vec<Stmt> = body
                        .iter()
                        .filter(|s| !matches!(s.node, StmtNode::Invariant(_) | StmtNode::Decreases(_)))
                        .cloned()
                        .collect();
                    self.verify_stmts(func, &body_non_inv, &mut loop_env, ensures, fn_decreases, proven_ensures_all, res);

                    // After loop exits: widen mutated vars, preserve invariants + negated condition
                    for v in &mutated {
                        env.invalidate_key(v);
                    }
                    for &(inv, _) in &loop_invs {
                        env.assume(inv);
                    }
                    if let Some(neg) = negate_expr(cond) {
                        env.assume(&neg);
                    }
                }
                StmtNode::ForEach(lv, iter_expr, body) => {
                    self.verify_expr(func, iter_expr, env, fn_decreases, res);
                    let mut loop_env = env.clone();
                    loop_env.invalidate_key(lv);
                    self.verify_stmts(func, body, &mut loop_env, ensures, fn_decreases, proven_ensures_all, res);
                    let mut mutated = HashSet::new();
                    collect_mutated_vars(body, &mut mutated);
                    for v in mutated {
                        env.invalidate_key(&v);
                    }
                }
                StmtNode::Match(scrut, arms) => {
                    self.verify_expr(func, scrut, env, fn_decreases, res);
                    let mut joined: Option<FactEnv> = None;
                    for (_, bindings, arm_body) in arms {
                        let mut arm_env = env.clone();
                        for b in bindings { arm_env.invalidate_key(b); }
                        self.verify_stmts(func, arm_body, &mut arm_env, ensures, fn_decreases, proven_ensures_all, res);
                        joined = Some(match joined {
                            None => arm_env,
                            Some(prev) => FactEnv::join(&prev, &arm_env),
                        });
                    }
                    if let Some(j) = joined { *env = j; }
                }
                StmtNode::Display(e) | StmtNode::ExprStmt(e) | StmtNode::MatchGuard(e) => {
                    self.verify_expr(func, e, env, fn_decreases, res);
                    // Track list length growth on `append_list(xs, val)`
                    if let ExprNode::Call(fname, args) = &e.node {
                        if fname == "append_list" && args.len() == 2 {
                            if let Some(lk) = FactEnv::key_of(&args[0]) {
                                let cur = env.list_lens.get(&lk).copied().unwrap_or_else(|| {
                                    let mut iv = Interval::top();
                                    iv.tighten_min(0);
                                    iv
                                });
                                let next = Interval::add(cur, Interval::exact(1));
                                env.list_lens.insert(lk.clone(), next);
                                env.intervals.insert(format!("len({})", lk), next);
                            }
                        }
                    }
                }
                StmtNode::Send(v, c) => {
                    self.verify_expr(func, v, env, fn_decreases, res);
                    self.verify_expr(func, c, env, fn_decreases, res);
                }
                StmtNode::Spawn(f, args) => {
                    for a in args { self.verify_expr(func, a, env, fn_decreases, res); }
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
                StmtNode::Break | StmtNode::Continue => {}
            }
        }
    }

    fn verify_expr(
        &self,
        func: &Function,
        expr: &Expr,
        env: &FactEnv,
        fn_decreases: Option<&(Expr, Span)>,
        res: &mut VerificationResult,
    ) {
        match &expr.node {
            ExprNode::Binary(l, op, r) => {
                self.verify_expr(func, l, env, fn_decreases, res);
                self.verify_expr(func, r, env, fn_decreases, res);
                if matches!(op, Op::Div | Op::Mod) {
                    let nz_cond = Expr::with_span(
                        ExprNode::Comparison(
                            r.clone(),
                            CompOp::NotEquals,
                            Box::new(Expr::new(ExprNode::Integer(0))),
                        ),
                        expr.span,
                    );
                    match env.check(&nz_cond) {
                        ProofStatus::Proven => {
                            res.obligations_proven += 1;
                            res.proven_div_spans.insert((expr.span.line, expr.span.col));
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
                self.verify_expr(func, l, env, fn_decreases, res);
                self.verify_expr(func, r, env, fn_decreases, res);
            }
            ExprNode::Call(callee, args) => {
                for a in args {
                    self.verify_expr(func, a, env, fn_decreases, res);
                }

                // 1. Static bounds-check elimination on `get_list` / `set_list`
                if (callee == "get_list" || callee == "set_list") && args.len() >= 2 {
                    if env.is_index_in_bounds(&args[0], &args[1]) {
                        res.proven_bounds_spans.insert((expr.span.line, expr.span.col));
                        res.obligations_proven += 1;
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

                // 2. Recursive termination check when calling self
                if callee == &func.name {
                    if let Some((dec_expr, _)) = fn_decreases {
                        let mut mapping = HashMap::new();
                        for ((p, _, _), a) in func.params.iter().zip(args.iter()) {
                            mapping.insert(p.clone(), a.clone());
                        }
                        let next_measure = substitute_expr_map(dec_expr, &mapping);
                        let dec_cond = Expr::with_span(
                            ExprNode::Comparison(
                                Box::new(next_measure.clone()),
                                CompOp::LessThan,
                                Box::new(dec_expr.clone()),
                            ),
                            expr.span,
                        );
                        match env.check(&dec_cond) {
                            ProofStatus::Proven => { res.obligations_proven += 1; }
                            ProofStatus::Violated(why) => {
                                res.errors.push(VerifyError {
                                    code: "E0055",
                                    message: format!(
                                        "Recursive call '{}' does not decrease termination measure '{}': {}",
                                        callee, fmt_expr(dec_expr), why
                                    ),
                                    span: expr.span,
                                    hint: Some(format!("Ensure {} < {} on every recursive call.", fmt_expr(&next_measure), fmt_expr(dec_expr))),
                                    fn_name: func.name.clone(),
                                    obligation: format!("{} < {}", fmt_expr(&next_measure), fmt_expr(dec_expr)),
                                });
                            }
                            ProofStatus::Unproven(_) if self.strict || func.is_total => {
                                res.errors.push(VerifyError {
                                    code: "E0055",
                                    message: format!(
                                        "Cannot prove recursive call '{}' decreases '{}' ({} < {})",
                                        callee, fmt_expr(dec_expr), fmt_expr(&next_measure), fmt_expr(dec_expr)
                                    ),
                                    span: expr.span,
                                    hint: Some("Guard the base case before recursing (e.g. `if n <= 0: return ...`).".to_string()),
                                    fn_name: func.name.clone(),
                                    obligation: format!("{} < {}", fmt_expr(&next_measure), fmt_expr(dec_expr)),
                                });
                            }
                            ProofStatus::Unproven(_) => {}
                        }
                    } else if func.is_total {
                        res.errors.push(VerifyError {
                            code: "E0056",
                            message: format!(
                                "Total recursive function '{}' must declare a `decreases` termination measure",
                                func.name
                            ),
                            span: expr.span,
                            hint: Some("Add `decreases <param>` (or `Decreasing <param>.`) at the start of the function.".to_string()),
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
                            match env.check(&inst) {
                                ProofStatus::Proven => {
                                    res.obligations_proven += 1;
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
            | ExprNode::Receive(i)
            | ExprNode::FieldAccess(i, _)
            | ExprNode::TryExpr(i)
            | ExprNode::Await(i)
            | ExprNode::Old(i) => self.verify_expr(func, i, env, fn_decreases, res),
            ExprNode::MethodCall(o, _, args) => {
                self.verify_expr(func, o, env, fn_decreases, res);
                for a in args { self.verify_expr(func, a, env, fn_decreases, res); }
            }
            ExprNode::StructCreate(_, fs) => {
                for (_, v) in fs { self.verify_expr(func, v, env, fn_decreases, res); }
            }
            ExprNode::EnumCreate(_, _, args) | ExprNode::ListLiteral(args) => {
                for a in args { self.verify_expr(func, a, env, fn_decreases, res); }
            }
            ExprNode::MapLiteral(es) => {
                for (k, v) in es {
                    self.verify_expr(func, k, env, fn_decreases, res);
                    self.verify_expr(func, v, env, fn_decreases, res);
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
}
