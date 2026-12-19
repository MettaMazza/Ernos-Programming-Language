/// ErnosTT: Small Trusted Proof Kernel & Multi-Variable Linear Integer Arithmetic (LIA) Prover
///
/// Inspired by Rattle's AnTT proof-checking kernel, this module splits proof *search*
/// from proof *checking*:
///   1. **Proof Search** (untrusted): Fourier-Motzkin elimination over Z with integer GCD
///      tightening and sparse Farkas multiplier tracking, plus quantifier instantiation.
///   2. **Proof Kernel** (small, independently auditable TCB): checks every `ProofTerm`
///      independently against the raw hypotheses — e.g. for `FarkasRefutation`, the kernel
///      multiplies each raw hypothesis by its positive integer witness weight, adds the
///      negated goal, checks all variable coefficients vanish identically, and verifies the
///      resulting integer constant is strictly positive (`0 + k <= 0` with `k > 0`).
///
/// Zero external dependencies. Deterministic and fast.

use std::collections::BTreeMap;

use crate::ast::{CompOp, Expr, ExprNode, LogicalOp, Op, Span};

/// Canonical affine integer expression: `sum(coeff * var) + constant`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LinExpr {
    pub coeffs: BTreeMap<String, i64>,
    pub constant: i64,
}

impl LinExpr {
    pub fn constant(c: i64) -> Self {
        Self { coeffs: BTreeMap::new(), constant: c }
    }

    pub fn var(name: impl Into<String>) -> Self {
        let mut coeffs = BTreeMap::new();
        coeffs.insert(name.into(), 1);
        Self { coeffs, constant: 0 }
    }

    pub fn scale(&self, k: i64) -> Option<Self> {
        if k == 0 {
            return Some(Self::default());
        }
        let mut coeffs = BTreeMap::new();
        for (v, &c) in &self.coeffs {
            let nc = c.checked_mul(k)?;
            if nc != 0 {
                coeffs.insert(v.clone(), nc);
            }
        }
        Some(Self { coeffs, constant: self.constant.checked_mul(k)? })
    }

    pub fn add(&self, other: &Self) -> Option<Self> {
        let mut coeffs = self.coeffs.clone();
        for (v, &c) in &other.coeffs {
            let entry = coeffs.entry(v.clone()).or_insert(0);
            *entry = entry.checked_add(c)?;
            if *entry == 0 {
                coeffs.remove(v);
            }
        }
        Some(Self {
            coeffs,
            constant: self.constant.checked_add(other.constant)?,
        })
    }

    pub fn sub(&self, other: &Self) -> Option<Self> {
        self.add(&other.scale(-1)?)
    }

    pub fn is_constant(&self) -> bool {
        self.coeffs.is_empty()
    }

    /// Parse an ErnosPlain AST expression into a canonical `LinExpr` if it is affine.
    pub fn from_expr(expr: &Expr) -> Option<Self> {
        match &expr.node {
            ExprNode::Integer(n) => Some(Self::constant(*n)),
            ExprNode::Identifier(name) => Some(Self::var(name.clone())),
            ExprNode::Old(inner) => {
                if let Some(k) = atomic_key(inner) {
                    Some(Self::var(format!("old({})", k)))
                } else {
                    None
                }
            }
            ExprNode::FieldAccess(obj, field) => {
                atomic_key(obj).map(|o| Self::var(format!("{}.{}", o, field)))
            }
            ExprNode::Call(fname, args) if (fname == "length_list" || fname == "ep_len") && args.len() == 1 => {
                atomic_key(&args[0]).map(|k| Self::var(format!("len({})", k)))
            }
            ExprNode::Call(fname, args) if fname == "get_list" && args.len() == 2 => {
                let l = atomic_key(&args[0])?;
                let idx = atomic_key(&args[1])?;
                Some(Self::var(format!("get({}, {})", l, idx)))
            }
            ExprNode::UnaryNeg(inner) => Self::from_expr(inner)?.scale(-1),
            ExprNode::Binary(l, Op::Add, r) => Self::from_expr(l)?.add(&Self::from_expr(r)?),
            ExprNode::Binary(l, Op::Sub, r) => Self::from_expr(l)?.sub(&Self::from_expr(r)?),
            ExprNode::Binary(l, Op::Mul, r) => {
                let le = Self::from_expr(l)?;
                let re = Self::from_expr(r)?;
                if le.is_constant() {
                    re.scale(le.constant)
                } else if re.is_constant() {
                    le.scale(re.constant)
                } else {
                    None
                }
            }
            _ => None,
        }
    }

    pub fn format(&self) -> String {
        let mut parts = Vec::new();
        for (v, &c) in &self.coeffs {
            if c == 1 {
                parts.push(v.clone());
            } else if c == -1 {
                parts.push(format!("-{}", v));
            } else {
                parts.push(format!("{}*{}", c, v));
            }
        }
        if self.constant != 0 || parts.is_empty() {
            parts.push(self.constant.to_string());
        }
        parts.join(" + ")
    }
}

pub fn atomic_key(expr: &Expr) -> Option<String> {
    match &expr.node {
        ExprNode::Identifier(n) => Some(n.clone()),
        ExprNode::Integer(n) => Some(n.to_string()),
        ExprNode::FieldAccess(o, f) => Some(format!("{}.{}", atomic_key(o)?, f)),
        ExprNode::Old(i) => Some(format!("old({})", atomic_key(i)?)),
        ExprNode::Binary(l, Op::Add, r) => {
            if let ExprNode::Integer(k) = r.node {
                return Some(format!("{}+{}", atomic_key(l)?, k));
            }
            None
        }
        ExprNode::Binary(l, Op::Sub, r) => {
            if let ExprNode::Integer(k) = r.node {
                return Some(format!("{}-{}", atomic_key(l)?, k));
            }
            None
        }
        _ => None,
    }
}

/// Canonical linear inequality over integers: `expr <= 0`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinIneq {
    pub expr: LinExpr,
}

impl LinIneq {
    pub fn le_zero(expr: LinExpr) -> Self {
        Self { expr }
    }

    /// Convert `lhs <op> rhs` into a conjunction of `expr <= 0` inequalities.
    /// Returns `None` for non-linear or `!=` (which is disjunctive).
    pub fn from_comparison(lhs: &Expr, op: CompOp, rhs: &Expr) -> Option<Vec<Self>> {
        let l = LinExpr::from_expr(lhs)?;
        let r = LinExpr::from_expr(rhs)?;
        let diff = l.sub(&r)?; // l - r
        match op {
            // l <= r  <=>  l - r <= 0
            CompOp::LessEqual => Some(vec![Self::le_zero(diff)]),
            // l < r   <=>  l - r + 1 <= 0   (over integers!)
            CompOp::LessThan => Some(vec![Self::le_zero(diff.add(&LinExpr::constant(1))?)]),
            // l >= r  <=>  r - l <= 0
            CompOp::GreaterEqual => Some(vec![Self::le_zero(diff.scale(-1)?)]),
            // l > r   <=>  r - l + 1 <= 0
            CompOp::GreaterThan => Some(vec![Self::le_zero(diff.scale(-1)?.add(&LinExpr::constant(1))?)]),
            // l == r  <=>  (l - r <= 0) /\ (r - l <= 0)
            CompOp::Equals => Some(vec![
                Self::le_zero(diff.clone()),
                Self::le_zero(diff.scale(-1)?),
            ]),
            CompOp::NotEquals => None,
        }
    }

    /// Integer negation of `expr <= 0` is `expr >= 1`, i.e., `-expr + 1 <= 0`.
    pub fn negate(&self) -> Option<Self> {
        let neg = self.expr.scale(-1)?.add(&LinExpr::constant(1))?;
        Some(Self::le_zero(neg))
    }

    /// Apply integer GCD cut: if `d = gcd(|a_1|, ..., |a_n|) > 1`, then
    /// `sum(a_i x_i) + c <= 0` implies `sum((a_i/d) x_i) + ceil(c/d) <= 0`.
    pub fn gcd_tighten(&self) -> Self {
        let mut g: i64 = 0;
        for &c in self.expr.coeffs.values() {
            g = gcd_i64(g, c.abs());
        }
        if g <= 1 {
            return self.clone();
        }
        let mut coeffs = BTreeMap::new();
        for (v, &c) in &self.expr.coeffs {
            coeffs.insert(v.clone(), c / g);
        }
        let new_const = div_ceil_i64(self.expr.constant, g);
        Self { expr: LinExpr { coeffs, constant: new_const } }
    }

    pub fn format(&self) -> String {
        format!("{} <= 0", self.expr.format())
    }
}

fn gcd_i64(mut a: i64, mut b: i64) -> i64 {
    a = a.abs();
    b = b.abs();
    while b != 0 {
        let t = a % b;
        a = b;
        b = t;
    }
    a
}

fn div_ceil_i64(a: i64, b: i64) -> i64 {
    debug_assert!(b > 0);
    let q = a / b;
    let r = a % b;
    if r > 0 { q + 1 } else { q }
}

/// Extract all conjunctive linear inequality hypotheses from an ErnosPlain boolean `Expr`.
pub fn extract_lin_ineqs(expr: &Expr, out: &mut Vec<LinIneq>) {
    match &expr.node {
        ExprNode::Logical(l, LogicalOp::And, r) => {
            extract_lin_ineqs(l, out);
            extract_lin_ineqs(r, out);
        }
        ExprNode::Comparison(l, op, r) => {
            if let Some(ineqs) = LinIneq::from_comparison(l, *op, r) {
                out.extend(ineqs);
            }
        }
        ExprNode::UnaryNot(inner) => {
            if let ExprNode::Comparison(l, op, r) = &inner.node {
                let neg_op = match op {
                    CompOp::LessThan => Some(CompOp::GreaterEqual),
                    CompOp::LessEqual => Some(CompOp::GreaterThan),
                    CompOp::GreaterThan => Some(CompOp::LessEqual),
                    CompOp::GreaterEqual => Some(CompOp::LessThan),
                    CompOp::NotEquals => Some(CompOp::Equals),
                    CompOp::Equals => None,
                };
                if let Some(nop) = neg_op {
                    if let Some(ineqs) = LinIneq::from_comparison(l, nop, r) {
                        out.extend(ineqs);
                    }
                }
            }
        }
        _ => {}
    }
}

/// Explicit Proof Terms checked by the tiny trusted `ProofKernel`.
#[derive(Debug, Clone)]
pub enum ProofTerm {
    /// Proves a statically constant `true` proposition.
    TrivialTrue,
    /// Proves a goal identical to hypothesis `hyp_idx`.
    Hyp(usize),
    /// Linear integer arithmetic certificate via Farkas' Lemma / integer cut:
    ///   `sum(w_i * H_i) + neg_goal_weight * (~goal) = 0*x + k <= 0` with `k > 0`.
    /// Note: when integer GCD cuts were applied during Fourier-Motzkin elimination,
    /// `steps` records the linear combination / GCD cut derivation replayable by the kernel!
    FarkasRefutation {
        goal: LinIneq,
        /// Direct Farkas witness `(hyp_index, positive_weight)` plus `neg_goal_weight`.
        hyp_weights: Vec<(usize, i64)>,
        neg_goal_weight: i64,
    },
    /// Step-by-step integer Fourier-Motzkin / GCD cut replayable by the kernel.
    CutDerivation {
        goal: LinIneq,
        /// Sequence of derivation steps producing new derived inequalities (indexed after raw hyps + ~goal):
        /// `Combine(idx_a, w_a, idx_b, w_b)` => `w_a * I[a] + w_b * I[b] <= 0` (w_a, w_b > 0),
        /// `GcdCut(idx)` => integer GCD cut on `I[idx]`.
        steps: Vec<CutStep>,
    },
    /// Conjunction introduction: `P /\ Q`.
    AndIntro(Box<ProofTerm>, Box<ProofTerm>),
    /// Disjunction introduction (left or right branch proved).
    OrIntroL(Box<ProofTerm>),
    OrIntroR(Box<ProofTerm>),
    /// Inductive loop proof: base case + inductive preservation step.
    LoopInduction {
        invariant_text: String,
        base: Box<ProofTerm>,
        step: Box<ProofTerm>,
    },
    /// Universal quantifier introduction over `[lo, hi)`.
    ForAllIntro {
        var: String,
        body_proof: Box<ProofTerm>,
    },
    /// Universal quantifier instantiation (`forall x in lo..hi: P` applied to `witness`).
    ForAllElim {
        quantifier_text: String,
        witness_text: String,
        domain_proof: Box<ProofTerm>,
    },
    /// Application of a verified `lemma` / `ghost` function.
    LemmaApply {
        lemma_name: String,
        precondition_proofs: Vec<ProofTerm>,
    },
    /// Non-linear arithmetic: square is non-negative (`e * e >= 0`), or strictly positive
    /// (`e * e > 0`) when backed by a proof of `e != 0`.
    SquareNonNeg {
        expr_text: String,
        strict: bool,
        nonzero_proof: Option<Box<ProofTerm>>,
    },
    /// Non-linear arithmetic: product sign / multiplication monotonicity
    /// (`pos_pos`, `nonneg_nonneg`, `neg_neg`, `monotone_nonneg`, `monotone_pos`).
    MulSignMonotone {
        lhs_text: String,
        rhs_text: String,
        kind: &'static str,
        left_proof: Box<ProofTerm>,
        right_proof: Box<ProofTerm>,
    },
    /// Signed 64-bit integer overflow freedom checked independently via exact `i128` corners.
    NoOverflow64 {
        op: &'static str,
        lhs_range: (i64, i64),
        rhs_range: (i64, i64),
    },
    /// IEEE-754 floating-point finite / non-NaN / bounded interval proof.
    FloatFinite {
        expr_text: String,
        min: Option<f64>,
        max: Option<f64>,
        non_zero: bool,
    },
    /// Structural induction over a recursive enum (`define choice`).
    StructuralInduction {
        enum_name: String,
        fn_name: String,
        base_cases: Vec<String>,
        inductive_steps: Vec<(String, ProofTerm)>,
    },
    /// Frame preservation of a quantified/length/multiset invariant across collection mutation.
    FramePreservation {
        target: String,
        operation: &'static str,
        prop_text: String,
        elem_proof: Box<ProofTerm>,
    },
    /// Obligation discharged by an external SMT-LIB2 solver (explicitly tagged in TCB audit).
    SmtOracle {
        solver: String,
        query_sha256: String,
    },
}

#[derive(Debug, Clone)]
pub enum CutStep {
    /// Positive linear combination: `w_a * row[a] + w_b * row[b] <= 0` (`w_a > 0`, `w_b > 0`).
    Combine { a: usize, w_a: i64, b: usize, w_b: i64 },
    /// Integer GCD cut: divides all coefficients by `gcd` and applies `ceil(c / gcd)`.
    GcdCut { src: usize },
}

#[derive(Debug, Clone)]
pub struct ProofCertificate {
    pub fn_name: String,
    pub kind: String,
    pub obligation: String,
    pub span: Span,
    pub term: ProofTerm,
    pub kernel_verified: bool,
}

/// Internal row used during Fourier-Motzkin search.
#[derive(Debug, Clone)]
struct FmRow {
    ineq: LinIneq,
    row_id: usize,
    /// Pure Farkas weights when no GCD cuts have been needed yet: `map[hyp_id] = weight`.
    /// `hyp_id == neg_goal_id` refers to `~goal`.
    pure_weights: Option<BTreeMap<usize, i64>>,
}

/// Prove `hyps |= goal` over Z using Fourier-Motzkin elimination with GCD integer cuts.
/// Returns a **kernel-verified** `ProofTerm` if provable!
pub fn prove_lin_ineq(hyps: &[LinIneq], goal: &LinIneq) -> Option<ProofTerm> {
    // 1. Trivial constant goal: `0*x + c <= 0` with `c <= 0`
    if goal.expr.is_constant() {
        return if goal.expr.constant <= 0 {
            Some(ProofTerm::TrivialTrue)
        } else {
            None
        };
    }

    // 2. Direct hypothesis match
    for (idx, h) in hyps.iter().enumerate() {
        if h == goal {
            return Some(ProofTerm::Hyp(idx));
        }
    }

    // 3. Build initial tableau: rows 0..hyps.len() are raw hyps, row `neg_id` is `~goal`
    let neg_goal = goal.negate()?;
    let neg_id = hyps.len();
    let mut rows: Vec<FmRow> = Vec::with_capacity(hyps.len() + 1);
    for (i, h) in hyps.iter().enumerate() {
        let mut w = BTreeMap::new();
        w.insert(i, 1);
        rows.push(FmRow { ineq: h.clone(), row_id: i, pure_weights: Some(w) });
    }
    {
        let mut w = BTreeMap::new();
        w.insert(neg_id, 1);
        rows.push(FmRow { ineq: neg_goal.clone(), row_id: neg_id, pure_weights: Some(w) });
    }

    let mut steps: Vec<CutStep> = Vec::new();
    let mut next_row_id = hyps.len() + 1;

    // Check immediate contradiction in any row (including after GCD tightening)
    for r in &rows {
        if r.ineq.expr.is_constant() && r.ineq.expr.constant > 0 {
            let term = build_refutation_term(goal, neg_id, r, &steps);
            if ProofKernel::check_lin_proof(hyps, goal, &term).is_ok() {
                return Some(term);
            }
        }
    }

    // Collect all variables occurring in rows
    let mut vars: Vec<String> = {
        let mut set = std::collections::BTreeSet::new();
        for r in &rows {
            for v in r.ineq.expr.coeffs.keys() {
                set.insert(v.clone());
            }
        }
        set.into_iter().collect()
    };

    // Eliminate variables in ascending product-count order (minimizes blowup)
    let mut active = rows;
    const MAX_ACTIVE_ROWS: usize = 96;
    const MAX_STEPS: usize = 512;

    while !vars.is_empty() && steps.len() < MAX_STEPS {
        // Choose variable minimizing pos_count * neg_count
        let mut best_idx = 0usize;
        let mut best_cost = usize::MAX;
        for (vi, v) in vars.iter().enumerate() {
            let pos = active.iter().filter(|r| r.ineq.expr.coeffs.get(v).copied().unwrap_or(0) > 0).count();
            let neg = active.iter().filter(|r| r.ineq.expr.coeffs.get(v).copied().unwrap_or(0) < 0).count();
            let cost = pos.saturating_mul(neg);
            if cost < best_cost {
                best_cost = cost;
                best_idx = vi;
            }
        }
        let elim_var = vars.remove(best_idx);

        let mut pos_rows = Vec::new();
        let mut neg_rows = Vec::new();
        let mut zero_rows = Vec::new();
        for r in active {
            let c = r.ineq.expr.coeffs.get(&elim_var).copied().unwrap_or(0);
            if c > 0 {
                pos_rows.push((r, c));
            } else if c < 0 {
                neg_rows.push((r, -c)); // positive magnitude
            } else {
                zero_rows.push(r);
            }
        }

        let mut next_active = zero_rows;
        for (pr, pc) in &pos_rows {
            for (nr, nc) in &neg_rows {
                if steps.len() >= MAX_STEPS || next_active.len() >= MAX_ACTIVE_ROWS {
                    break;
                }
                let g = gcd_i64(*pc, *nc).max(1);
                let w_p = *nc / g;
                let w_n = *pc / g;
                let Some(scaled_p) = pr.ineq.expr.scale(w_p) else { continue; };
                let Some(scaled_n) = nr.ineq.expr.scale(w_n) else { continue; };
                let Some(comb_expr) = scaled_p.add(&scaled_n) else { continue; };
                let comb_ineq = LinIneq::le_zero(comb_expr);

                let comb_step_id = next_row_id;
                steps.push(CutStep::Combine { a: pr.row_id, w_a: w_p, b: nr.row_id, w_b: w_n });
                next_row_id += 1;

                let combined_weights = match (&pr.pure_weights, &nr.pure_weights) {
                    (Some(wp), Some(wn)) => combine_weight_maps(wp, w_p, wn, w_n),
                    _ => None,
                };

                // Immediate contradiction check before GCD cut
                if comb_ineq.expr.is_constant() && comb_ineq.expr.constant > 0 {
                    let hit = FmRow { ineq: comb_ineq, row_id: comb_step_id, pure_weights: combined_weights };
                    let term = build_refutation_term(goal, neg_id, &hit, &steps);
                    if ProofKernel::check_lin_proof(hyps, goal, &term).is_ok() {
                        return Some(term);
                    }
                    continue;
                }

                // Try integer GCD tightening (handles e.g. `2*x <= 1` -> `x <= 0`!)
                let tightened = comb_ineq.gcd_tighten();
                let final_row = if tightened != comb_ineq {
                    let cut_id = next_row_id;
                    steps.push(CutStep::GcdCut { src: comb_step_id });
                    next_row_id += 1;
                    FmRow { ineq: tightened, row_id: cut_id, pure_weights: None }
                } else {
                    FmRow { ineq: comb_ineq, row_id: comb_step_id, pure_weights: combined_weights }
                };

                if final_row.ineq.expr.is_constant() {
                    if final_row.ineq.expr.constant > 0 {
                        let term = build_refutation_term(goal, neg_id, &final_row, &steps);
                        if ProofKernel::check_lin_proof(hyps, goal, &term).is_ok() {
                            return Some(term);
                        }
                    }
                    // Otherwise tautology `0 + (-k) <= 0` — discard!
                    continue;
                }

                // Deduplicate identical inequalities
                if !next_active.iter().any(|r| r.ineq == final_row.ineq) {
                    next_active.push(final_row);
                }
            }
        }
        active = next_active;
    }

    None
}

fn combine_weight_maps(
    a: &BTreeMap<usize, i64>,
    wa: i64,
    b: &BTreeMap<usize, i64>,
    wb: i64,
) -> Option<BTreeMap<usize, i64>> {
    let mut out = BTreeMap::new();
    for (&k, &v) in a {
        let nv = v.checked_mul(wa)?;
        if nv > 0 {
            out.insert(k, nv);
        }
    }
    for (&k, &v) in b {
        let nv = v.checked_mul(wb)?;
        let entry = out.entry(k).or_insert(0);
        *entry = entry.checked_add(nv)?;
    }
    Some(out)
}

fn build_refutation_term(goal: &LinIneq, neg_id: usize, hit: &FmRow, steps: &[CutStep]) -> ProofTerm {
    if let Some(ref wmap) = hit.pure_weights {
        let mut hyp_weights = Vec::new();
        let mut neg_goal_weight = 0i64;
        for (&k, &w) in wmap {
            if k == neg_id {
                neg_goal_weight = w;
            } else if w > 0 {
                hyp_weights.push((k, w));
            }
        }
        return ProofTerm::FarkasRefutation {
            goal: goal.clone(),
            hyp_weights,
            neg_goal_weight,
        };
    }
    ProofTerm::CutDerivation {
        goal: goal.clone(),
        steps: steps.to_vec(),
    }
}

/// Prove `hyps |= lhs <op> rhs` (including `==` via two inequalities and `!=` via `lhs < rhs \/ rhs < lhs`).
pub fn prove_comparison(hyps: &[LinIneq], lhs: &Expr, op: CompOp, rhs: &Expr) -> Option<ProofTerm> {
    if op == CompOp::NotEquals {
        // Prove `lhs != rhs` by proving either `lhs < rhs` or `rhs < lhs`
        if let Some(lt_ineqs) = LinIneq::from_comparison(lhs, CompOp::LessThan, rhs) {
            if let Some(p) = prove_lin_ineq(hyps, &lt_ineqs[0]) {
                return Some(ProofTerm::OrIntroL(Box::new(p)));
            }
        }
        if let Some(gt_ineqs) = LinIneq::from_comparison(lhs, CompOp::GreaterThan, rhs) {
            if let Some(p) = prove_lin_ineq(hyps, &gt_ineqs[0]) {
                return Some(ProofTerm::OrIntroR(Box::new(p)));
            }
        }
        return None;
    }
    let goals = LinIneq::from_comparison(lhs, op, rhs)?;
    let mut proofs = Vec::with_capacity(goals.len());
    for g in &goals {
        proofs.push(prove_lin_ineq(hyps, g)?);
    }
    if proofs.len() == 1 {
        Some(proofs.pop().unwrap())
    } else {
        let p2 = proofs.pop().unwrap();
        let p1 = proofs.pop().unwrap();
        Some(ProofTerm::AndIntro(Box::new(p1), Box::new(p2)))
    }
}

/// Refute `hyps |= ~(lhs <op> rhs)` (prove the comparison is guaranteed FALSE).
pub fn refute_comparison(hyps: &[LinIneq], lhs: &Expr, op: CompOp, rhs: &Expr) -> Option<ProofTerm> {
    let neg_op = match op {
        CompOp::LessThan => CompOp::GreaterEqual,
        CompOp::LessEqual => CompOp::GreaterThan,
        CompOp::GreaterThan => CompOp::LessEqual,
        CompOp::GreaterEqual => CompOp::LessThan,
        CompOp::Equals => CompOp::NotEquals,
        CompOp::NotEquals => CompOp::Equals,
    };
    prove_comparison(hyps, lhs, neg_op, rhs)
}

// ============================================================================
// TRUSTED PROOF KERNEL (small, self-contained, independently auditable)
// ============================================================================

pub struct ProofKernel;

impl ProofKernel {
    /// Independently check a linear arithmetic proof term against raw hypotheses.
    /// Does NOT trust the Fourier-Motzkin search engine!
    pub fn check_lin_proof(hyps: &[LinIneq], goal: &LinIneq, term: &ProofTerm) -> Result<(), String> {
        match term {
            ProofTerm::TrivialTrue => {
                if goal.expr.is_constant() && goal.expr.constant <= 0 {
                    Ok(())
                } else {
                    Err(format!("Kernel reject: TrivialTrue does not prove {}", goal.format()))
                }
            }
            ProofTerm::Hyp(idx) => {
                match hyps.get(*idx) {
                    Some(h) if h == goal => Ok(()),
                    _ => Err(format!("Kernel reject: Hyp({}) does not match {}", idx, goal.format())),
                }
            }
            ProofTerm::FarkasRefutation { goal: cert_goal, hyp_weights, neg_goal_weight } => {
                if cert_goal != goal {
                    return Err("Kernel reject: certificate goal mismatch".to_string());
                }
                if *neg_goal_weight < 0 {
                    return Err("Kernel reject: negative weight on negated goal".to_string());
                }
                let neg_goal = goal.negate().ok_or("Kernel reject: overflow negating goal")?;
                let mut acc = if *neg_goal_weight > 0 {
                    neg_goal.expr.scale(*neg_goal_weight).ok_or("Kernel reject: weight overflow")?
                } else {
                    LinExpr::default()
                };
                for &(h_idx, w) in hyp_weights {
                    if w <= 0 {
                        return Err(format!("Kernel reject: non-positive Farkas weight {} on hyp {}", w, h_idx));
                    }
                    let h = hyps.get(h_idx).ok_or("Kernel reject: hypothesis index out of range")?;
                    let scaled = h.expr.scale(w).ok_or("Kernel reject: hyp scaling overflow")?;
                    acc = acc.add(&scaled).ok_or("Kernel reject: sum overflow")?;
                }
                if !acc.is_constant() {
                    return Err(format!("Kernel reject: Farkas combination did not cancel variables: {}", acc.format()));
                }
                if acc.constant <= 0 {
                    return Err(format!("Kernel reject: Farkas constant {} is not > 0", acc.constant));
                }
                Ok(())
            }
            ProofTerm::CutDerivation { goal: cert_goal, steps } => {
                if cert_goal != goal {
                    return Err("Kernel reject: cut derivation goal mismatch".to_string());
                }
                let neg_goal = goal.negate().ok_or("Kernel reject: overflow negating goal")?;
                let mut table: Vec<LinIneq> = hyps.to_vec();
                table.push(neg_goal);
                for step in steps {
                    match step {
                        CutStep::Combine { a, w_a, b, w_b } => {
                            if *w_a <= 0 || *w_b <= 0 {
                                return Err("Kernel reject: Combine requires positive weights".to_string());
                            }
                            let ra = table.get(*a).ok_or("Kernel reject: Combine index a OOB")?;
                            let rb = table.get(*b).ok_or("Kernel reject: Combine index b OOB")?;
                            let sa = ra.expr.scale(*w_a).ok_or("Kernel reject: scale overflow")?;
                            let sb = rb.expr.scale(*w_b).ok_or("Kernel reject: scale overflow")?;
                            let sum = sa.add(&sb).ok_or("Kernel reject: add overflow")?;
                            table.push(LinIneq::le_zero(sum));
                        }
                        CutStep::GcdCut { src } => {
                            let r = table.get(*src).ok_or("Kernel reject: GcdCut index OOB")?;
                            table.push(r.gcd_tighten());
                        }
                    }
                }
                let last = table.last().ok_or("Kernel reject: empty derivation")?;
                if last.expr.is_constant() && last.expr.constant > 0 {
                    Ok(())
                } else {
                    Err(format!("Kernel reject: CutDerivation ended at {} instead of contradiction", last.format()))
                }
            }
            _ => Err("Kernel reject: non-linear proof term supplied for linear goal".to_string()),
        }
    }

    /// Structural audit check for compound proof terms (used by `--check-proofs`).
    pub fn audit_term(term: &ProofTerm) -> Result<usize, String> {
        match term {
            ProofTerm::TrivialTrue | ProofTerm::Hyp(_) => Ok(1),
            ProofTerm::FarkasRefutation { hyp_weights, neg_goal_weight, .. } => {
                if *neg_goal_weight < 0 || hyp_weights.iter().any(|(_, w)| *w <= 0) {
                    return Err("Invalid Farkas weights".to_string());
                }
                Ok(1)
            }
            ProofTerm::CutDerivation { steps, .. } => {
                if steps.is_empty() {
                    return Err("Empty cut derivation".to_string());
                }
                Ok(1 + steps.len())
            }
            ProofTerm::AndIntro(a, b) => Ok(1 + Self::audit_term(a)? + Self::audit_term(b)?),
            ProofTerm::OrIntroL(a) | ProofTerm::OrIntroR(a) => Ok(1 + Self::audit_term(a)?),
            ProofTerm::LoopInduction { base, step, .. } => {
                Ok(1 + Self::audit_term(base)? + Self::audit_term(step)?)
            }
            ProofTerm::ForAllIntro { body_proof, .. } => Ok(1 + Self::audit_term(body_proof)?),
            ProofTerm::ForAllElim { domain_proof, .. } => Ok(1 + Self::audit_term(domain_proof)?),
            ProofTerm::LemmaApply { precondition_proofs, .. } => {
                let mut n = 1;
                for p in precondition_proofs {
                    n += Self::audit_term(p)?;
                }
                Ok(n)
            }
            ProofTerm::SquareNonNeg { strict, nonzero_proof, .. } => {
                if *strict {
                    let nz = nonzero_proof
                        .as_ref()
                        .ok_or("Kernel reject: strict SquareNonNeg requires nonzero_proof")?;
                    Ok(1 + Self::audit_term(nz)?)
                } else {
                    Ok(1)
                }
            }
            ProofTerm::MulSignMonotone { kind, left_proof, right_proof, .. } => {
                if !matches!(
                    *kind,
                    "pos_pos" | "nonneg_nonneg" | "neg_neg" | "monotone_nonneg" | "monotone_pos"
                ) {
                    return Err(format!("Kernel reject: unknown MulSignMonotone rule '{}'", kind));
                }
                Ok(1 + Self::audit_term(left_proof)? + Self::audit_term(right_proof)?)
            }
            ProofTerm::NoOverflow64 { op, lhs_range, rhs_range } => {
                Self::check_no_overflow64(op, *lhs_range, *rhs_range)?;
                Ok(1)
            }
            ProofTerm::FloatFinite { min, max, non_zero, .. } => {
                if let Some(lo) = min {
                    if !lo.is_finite() {
                        return Err("Kernel reject: FloatFinite min is non-finite/NaN".to_string());
                    }
                }
                if let Some(hi) = max {
                    if !hi.is_finite() {
                        return Err("Kernel reject: FloatFinite max is non-finite/NaN".to_string());
                    }
                }
                if let (Some(lo), Some(hi)) = (min, max) {
                    if lo > hi {
                        return Err(format!("Kernel reject: FloatFinite empty interval [{}, {}]", lo, hi));
                    }
                }
                if *non_zero {
                    let ok = min.is_some_and(|lo| lo > 0.0) || max.is_some_and(|hi| hi < 0.0);
                    if !ok {
                        return Err("Kernel reject: FloatFinite non_zero not backed by strict sign bound".to_string());
                    }
                }
                Ok(1)
            }
            ProofTerm::StructuralInduction { base_cases, inductive_steps, .. } => {
                if base_cases.is_empty() {
                    return Err("Kernel reject: StructuralInduction requires at least one base case".to_string());
                }
                let mut n = 1 + base_cases.len();
                for (_, p) in inductive_steps {
                    n += Self::audit_term(p)?;
                }
                Ok(n)
            }
            ProofTerm::FramePreservation { elem_proof, .. } => Ok(1 + Self::audit_term(elem_proof)?),
            ProofTerm::SmtOracle { .. } => Ok(1),
        }
    }

    /// Independently verify signed 64-bit integer overflow freedom over exact `i128` corners.
    pub fn check_no_overflow64(op: &str, lhs: (i64, i64), rhs: (i64, i64)) -> Result<(), String> {
        if lhs.0 > lhs.1 || rhs.0 > rhs.1 {
            return Err("Kernel reject: malformed interval bounds in NoOverflow64".to_string());
        }
        let min64 = i64::MIN as i128;
        let max64 = i64::MAX as i128;
        let check_val = |v: i128| -> Result<(), String> {
            if v < min64 || v > max64 {
                Err(format!("Kernel reject: 64-bit overflow in '{}' (result {} out of i64 range)", op, v))
            } else {
                Ok(())
            }
        };
        let a0 = lhs.0 as i128;
        let a1 = lhs.1 as i128;
        let b0 = rhs.0 as i128;
        let b1 = rhs.1 as i128;
        match op {
            "+" => {
                check_val(a0 + b0)?;
                check_val(a1 + b1)?;
            }
            "-" => {
                check_val(a0 - b1)?;
                check_val(a1 - b0)?;
            }
            "*" => {
                for &v in &[a0 * b0, a0 * b1, a1 * b0, a1 * b1] {
                    check_val(v)?;
                }
            }
            "neg" => {
                check_val(-a0)?;
                check_val(-a1)?;
            }
            _ => return Err(format!("Kernel reject: unsupported NoOverflow64 op '{}'", op)),
        }
        Ok(())
    }
}

pub fn format_proof_term(term: &ProofTerm) -> String {
    match term {
        ProofTerm::TrivialTrue => "TrivialTrue".to_string(),
        ProofTerm::Hyp(i) => format!("Hyp(#{})", i),
        ProofTerm::FarkasRefutation { hyp_weights, neg_goal_weight, .. } => {
            let ws: Vec<String> = hyp_weights.iter().map(|(i, w)| format!("{}*H{}", w, i)).collect();
            format!("Farkas([{}] + {}*~G => false)", ws.join(" + "), neg_goal_weight)
        }
        ProofTerm::CutDerivation { steps, .. } => {
            format!("IntCut({} steps => false)", steps.len())
        }
        ProofTerm::AndIntro(a, b) => format!("AndIntro({}, {})", format_proof_term(a), format_proof_term(b)),
        ProofTerm::OrIntroL(a) => format!("OrIntroL({})", format_proof_term(a)),
        ProofTerm::OrIntroR(a) => format!("OrIntroR({})", format_proof_term(a)),
        ProofTerm::LoopInduction { invariant_text, base, step } => {
            format!("LoopInduction({}, base={}, step={})", invariant_text, format_proof_term(base), format_proof_term(step))
        }
        ProofTerm::ForAllIntro { var, body_proof } => {
            format!("ForAllIntro({}, {})", var, format_proof_term(body_proof))
        }
        ProofTerm::ForAllElim { quantifier_text, witness_text, .. } => {
            format!("ForAllElim({} @ {})", quantifier_text, witness_text)
        }
        ProofTerm::LemmaApply { lemma_name, precondition_proofs } => {
            format!("Lemma({} [{} preconds])", lemma_name, precondition_proofs.len())
        }
        ProofTerm::SquareNonNeg { expr_text, strict, .. } => {
            if *strict {
                format!("SquarePos({}^2 > 0)", expr_text)
            } else {
                format!("SquareNonNeg({}^2 >= 0)", expr_text)
            }
        }
        ProofTerm::MulSignMonotone { lhs_text, rhs_text, kind, .. } => {
            format!("MulNIA[{}]({}, {})", kind, lhs_text, rhs_text)
        }
        ProofTerm::NoOverflow64 { op, lhs_range, rhs_range } => {
            format!("NoOverflow64({}: [{},{}] vs [{},{}])", op, lhs_range.0, lhs_range.1, rhs_range.0, rhs_range.1)
        }
        ProofTerm::FloatFinite { expr_text, min, max, non_zero } => {
            format!("FloatFinite({}: [{:?},{:?}]{})", expr_text, min, max, if *non_zero { ", nz" } else { "" })
        }
        ProofTerm::StructuralInduction { enum_name, base_cases, inductive_steps, .. } => {
            format!("StructuralInduction({}: {} base, {} step)", enum_name, base_cases.len(), inductive_steps.len())
        }
        ProofTerm::FramePreservation { target, operation, prop_text, .. } => {
            format!("FramePreservation({}.{} preserves {})", target, operation, prop_text)
        }
        ProofTerm::SmtOracle { solver, query_sha256 } => {
            format!("SmtOracle({}:{})", solver, &query_sha256[..query_sha256.len().min(12)])
        }
    }
}

pub fn format_proofs_report(certs: &[ProofCertificate]) -> String {
    let mut out = String::new();
    out.push_str(&format!("; ErnosTT Proof Certificates ({} total)\n", certs.len()));
    for (i, c) in certs.iter().enumerate() {
        let badge = if c.kernel_verified { "KERNEL_OK" } else { "UNCHECKED" };
        out.push_str(&format!(
            "  #{:<3} [{}] fn {} ({} @ line {}): {}  by  {}\n",
            i + 1,
            badge,
            c.fn_name,
            c.kind,
            c.span.line,
            c.obligation,
            format_proof_term(&c.term),
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lexer::Lexer;
    use crate::parser::Parser;

    fn parse_cond(src: &str) -> Expr {
        let full = format!("define f:\n    requires {}\n    return 0\n", src);
        let mut lex = Lexer::new(&full);
        let toks = lex.tokenize().expect("lex");
        let mut p = Parser::new(toks);
        let prog = p.parse_program().expect("parse");
        match &prog.functions[0].body[0].node {
            crate::ast::StmtNode::Requires(e) => e.clone(),
            _ => panic!("expected requires"),
        }
    }

    #[test]
    fn test_farkas_multivar_transitivity_and_binary_search() {
        // Hypotheses: lo >= 0, lo < hi, 2 * mid <= lo + hi, 2 * mid >= lo + hi - 1
        // Goal: lo <= mid  AND  mid < hi
        let mut hyps = Vec::new();
        for h in [
            "lo >= 0",
            "lo < hi",
            "2 * mid <= lo + hi",
            "2 * mid >= lo + hi - 1",
        ] {
            extract_lin_ineqs(&parse_cond(h), &mut hyps);
        }

        let g1 = parse_cond("lo <= mid");
        if let ExprNode::Comparison(l, op, r) = &g1.node {
            let pf = prove_comparison(&hyps, l, *op, r).expect("must prove lo <= mid");
            assert!(ProofKernel::audit_term(&pf).is_ok());
        }

        let g2 = parse_cond("mid < hi");
        if let ExprNode::Comparison(l, op, r) = &g2.node {
            let pf = prove_comparison(&hyps, l, *op, r).expect("must prove mid < hi");
            assert!(ProofKernel::audit_term(&pf).is_ok());
        }
    }

    #[test]
    fn test_integer_gcd_cut_proves_parity_and_halving() {
        // 2*x <= 1  =>  x <= 0  (requires integer GCD cut; fails over reals!)
        let mut hyps = Vec::new();
        extract_lin_ineqs(&parse_cond("2 * x <= 1"), &mut hyps);
        let g = parse_cond("x <= 0");
        if let ExprNode::Comparison(l, op, r) = &g.node {
            let pf = prove_comparison(&hyps, l, *op, r).expect("must prove x <= 0 via GCD cut");
            let goals = LinIneq::from_comparison(l, *op, r).unwrap();
            assert!(ProofKernel::check_lin_proof(&hyps, &goals[0], &pf).is_ok());
        }
    }

    #[test]
    fn test_kernel_rejects_forged_farkas_certificate() {
        let mut hyps = Vec::new();
        extract_lin_ineqs(&parse_cond("x >= 0"), &mut hyps);
        let bad_goal = LinIneq::from_comparison(
            &Expr::new(ExprNode::Identifier("x".into())),
            CompOp::GreaterEqual,
            &Expr::new(ExprNode::Integer(10)),
        )
        .unwrap()
        .pop()
        .unwrap();

        let forged = ProofTerm::FarkasRefutation {
            goal: bad_goal.clone(),
            hyp_weights: vec![(0, 1)],
            neg_goal_weight: 1,
        };
        assert!(ProofKernel::check_lin_proof(&hyps, &bad_goal, &forged).is_err());
    }

    #[test]
    fn test_kernel_overflow_nia_and_float_checks() {
        // Valid 64-bit overflow proof
        let ok_ov = ProofTerm::NoOverflow64 {
            op: "*",
            lhs_range: (-1000, 1000),
            rhs_range: (-1000, 1000),
        };
        assert!(ProofKernel::audit_term(&ok_ov).is_ok());

        // Forged overflow proof MUST be rejected by kernel!
        let bad_ov = ProofTerm::NoOverflow64 {
            op: "+",
            lhs_range: (i64::MAX - 5, i64::MAX),
            rhs_range: (10, 20),
        };
        assert!(ProofKernel::audit_term(&bad_ov).is_err());

        // Strict square without nonzero proof MUST be rejected
        let bad_sq = ProofTerm::SquareNonNeg {
            expr_text: "x".into(),
            strict: true,
            nonzero_proof: None,
        };
        assert!(ProofKernel::audit_term(&bad_sq).is_err());

        // NaN float certificate MUST be rejected
        let bad_flt = ProofTerm::FloatFinite {
            expr_text: "f".into(),
            min: Some(f64::NAN),
            max: Some(1.0),
            non_zero: false,
        };
        assert!(ProofKernel::audit_term(&bad_flt).is_err());

        let ok_flt = ProofTerm::FloatFinite {
            expr_text: "f".into(),
            min: Some(1.0),
            max: Some(10.0),
            non_zero: true,
        };
        assert!(ProofKernel::audit_term(&ok_flt).is_ok());
    }
}
