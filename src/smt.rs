/// SMT-LIB2 Translation & Optional External Solver Bridge (`z3` / `cvc5`)
///
/// Zero Rust crate dependencies: emits standard SMT-LIB2 scripts for arbitrary
/// ErnosPlain verification conditions (including non-linear integer arithmetic,
/// arrays/lists, `old(...)` snapshots, and universal/existential quantifiers),
/// supports `--emit-smt` for offline auditing/replay, and optionally invokes
/// `z3` or `cvc5` when available on `$PATH` (`--smt=auto|z3|cvc5|off`).

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::process::{Command, Stdio};

use crate::ast::{CompOp, Expr, ExprNode, LogicalOp, Op, QuantDomain};
use crate::verify_cache::sha256_hex;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SmtMode {
    Off,
    Auto,
    Z3,
    Cvc5,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SmtOutcome {
    /// Negated goal is `unsat` -> goal is PROVEN!
    Proven { solver: String, query_sha256: String },
    /// Negated goal is `sat` -> counterexample exists (goal REFUTED)!
    Counterexample { solver: String, model: String },
    /// Solver unavailable, disabled, or returned `unknown`.
    Unknown,
}

#[derive(Debug, Clone)]
pub struct SmtQueryRecord {
    pub fn_name: String,
    pub obligation: String,
    pub smt2: String,
    pub sha256: String,
    pub outcome: String,
}

/// Detect which SMT solver binary is available for the requested mode.
pub fn resolve_solver_binary(mode: SmtMode) -> Option<(&'static str, Vec<&'static str>)> {
    let probe = |bin: &str| -> bool {
        Command::new(bin)
            .arg("--version")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    };
    match mode {
        SmtMode::Off => None,
        SmtMode::Z3 => {
            if probe("z3") {
                Some(("z3", vec!["-in", "-smt2", "-T:2"]))
            } else {
                None
            }
        }
        SmtMode::Cvc5 => {
            if probe("cvc5") {
                Some(("cvc5", vec!["--lang", "smt2", "--tlimit=2000"]))
            } else {
                None
            }
        }
        SmtMode::Auto => {
            if probe("z3") {
                Some(("z3", vec!["-in", "-smt2", "-T:2"]))
            } else if probe("cvc5") {
                Some(("cvc5", vec!["--lang", "smt2", "--tlimit=2000"]))
            } else {
                None
            }
        }
    }
}

/// Sanitize an ErnosPlain symbol into a valid SMT-LIB2 identifier.
fn smt_sym(raw: &str) -> String {
    let mut s = String::with_capacity(raw.len() + 4);
    s.push_str("v_");
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            s.push(ch);
        } else {
            s.push('_');
        }
    }
    s
}

#[derive(Default)]
struct SmtCollector {
    int_vars: BTreeSet<String>,
    arr_vars: BTreeSet<String>,
    len_vars: BTreeSet<String>,
    uf_decls: BTreeMap<String, usize>,
}

impl SmtCollector {
    fn collect_expr(&mut self, expr: &Expr, bound: &BTreeSet<String>) {
        match &expr.node {
            ExprNode::Identifier(n) => {
                if !bound.contains(n) {
                    self.int_vars.insert(smt_sym(n));
                }
            }
            ExprNode::Old(inner) => {
                if let Some(k) = crate::proof_kernel::atomic_key(inner) {
                    self.int_vars.insert(smt_sym(&format!("old_{}", k)));
                }
            }
            ExprNode::FieldAccess(o, f) => {
                if let Some(k) = crate::proof_kernel::atomic_key(o) {
                    self.int_vars.insert(smt_sym(&format!("{}_{}", k, f)));
                }
            }
            ExprNode::Binary(l, _, r) | ExprNode::Comparison(l, _, r) | ExprNode::Logical(l, _, r) => {
                self.collect_expr(l, bound);
                self.collect_expr(r, bound);
            }
            ExprNode::UnaryNot(i) | ExprNode::UnaryNeg(i) => self.collect_expr(i, bound),
            ExprNode::Call(fname, args) => {
                if (fname == "length_list" || fname == "ep_len") && args.len() == 1 {
                    if let Some(k) = crate::proof_kernel::atomic_key(&args[0]) {
                        self.len_vars.insert(smt_sym(&format!("len_{}", k)));
                    }
                } else if fname == "get_list" && args.len() == 2 {
                    if let Some(k) = crate::proof_kernel::atomic_key(&args[0]) {
                        self.arr_vars.insert(smt_sym(&format!("arr_{}", k)));
                    }
                    self.collect_expr(&args[1], bound);
                } else {
                    self.uf_decls.insert(smt_sym(fname), args.len());
                    for a in args {
                        self.collect_expr(a, bound);
                    }
                }
            }
            ExprNode::ForAll { var, domain, body } | ExprNode::Exists { var, domain, body } => {
                match domain {
                    QuantDomain::Range(lo, hi) => {
                        self.collect_expr(lo, bound);
                        self.collect_expr(hi, bound);
                    }
                    QuantDomain::List(xs) => {
                        if let Some(k) = crate::proof_kernel::atomic_key(xs) {
                            self.arr_vars.insert(smt_sym(&format!("arr_{}", k)));
                            self.len_vars.insert(smt_sym(&format!("len_{}", k)));
                        }
                    }
                }
                let mut inner_bound = bound.clone();
                inner_bound.insert(var.clone());
                self.collect_expr(body, &inner_bound);
            }
            _ => {}
        }
    }
}

fn emit_smt_expr(expr: &Expr, bound: &BTreeSet<String>) -> Option<String> {
    match &expr.node {
        ExprNode::Integer(n) => {
            if *n < 0 {
                Some(format!("(- {})", n.unsigned_abs()))
            } else {
                Some(n.to_string())
            }
        }
        ExprNode::BoolLiteral(b) => Some(if *b { "true".to_string() } else { "false".to_string() }),
        ExprNode::Identifier(n) => Some(smt_sym(n)),
        ExprNode::Old(inner) => {
            let k = crate::proof_kernel::atomic_key(inner)?;
            Some(smt_sym(&format!("old_{}", k)))
        }
        ExprNode::FieldAccess(o, f) => {
            let k = crate::proof_kernel::atomic_key(o)?;
            Some(smt_sym(&format!("{}_{}", k, f)))
        }
        ExprNode::UnaryNeg(i) => Some(format!("(- {})", emit_smt_expr(i, bound)?)),
        ExprNode::UnaryNot(i) => Some(format!("(not {})", emit_smt_expr(i, bound)?)),
        ExprNode::Binary(l, op, r) => {
            let ls = emit_smt_expr(l, bound)?;
            let rs = emit_smt_expr(r, bound)?;
            let sop = match op {
                Op::Add => "+",
                Op::Sub => "-",
                Op::Mul => "*",
                Op::Div => "div",
                Op::Mod => "mod",
            };
            Some(format!("({} {} {})", sop, ls, rs))
        }
        ExprNode::Comparison(l, op, r) => {
            let ls = emit_smt_expr(l, bound)?;
            let rs = emit_smt_expr(r, bound)?;
            match op {
                CompOp::LessThan => Some(format!("(< {} {})", ls, rs)),
                CompOp::LessEqual => Some(format!("(<= {} {})", ls, rs)),
                CompOp::GreaterThan => Some(format!("(> {} {})", ls, rs)),
                CompOp::GreaterEqual => Some(format!("(>= {} {})", ls, rs)),
                CompOp::Equals => Some(format!("(= {} {})", ls, rs)),
                CompOp::NotEquals => Some(format!("(not (= {} {}))", ls, rs)),
            }
        }
        ExprNode::Logical(l, op, r) => {
            let ls = emit_smt_expr(l, bound)?;
            let rs = emit_smt_expr(r, bound)?;
            let sop = match op {
                LogicalOp::And => "and",
                LogicalOp::Or => "or",
            };
            Some(format!("({} {} {})", sop, ls, rs))
        }
        ExprNode::Call(fname, args) => {
            if (fname == "length_list" || fname == "ep_len") && args.len() == 1 {
                let k = crate::proof_kernel::atomic_key(&args[0])?;
                return Some(smt_sym(&format!("len_{}", k)));
            }
            if fname == "get_list" && args.len() == 2 {
                let k = crate::proof_kernel::atomic_key(&args[0])?;
                let idx = emit_smt_expr(&args[1], bound)?;
                return Some(format!("(select {} {})", smt_sym(&format!("arr_{}", k)), idx));
            }
            let mut rendered = Vec::with_capacity(args.len());
            for a in args {
                rendered.push(emit_smt_expr(a, bound)?);
            }
            if rendered.is_empty() {
                Some(smt_sym(fname))
            } else {
                Some(format!("({} {})", smt_sym(fname), rendered.join(" ")))
            }
        }
        ExprNode::ForAll { var, domain, body } | ExprNode::Exists { var, domain, body } => {
            let is_forall = matches!(expr.node, ExprNode::ForAll { .. });
            let q = if is_forall { "forall" } else { "exists" };
            let mut inner_bound = bound.clone();
            inner_bound.insert(var.clone());
            let qv = smt_sym(var);
            match domain {
                QuantDomain::Range(lo, hi) => {
                    let los = emit_smt_expr(lo, bound)?;
                    let his = emit_smt_expr(hi, bound)?;
                    let bs = emit_smt_expr(body, &inner_bound)?;
                    if is_forall {
                        Some(format!("({} (({} Int)) (=> (and (<= {} {}) (< {} {})) {}))", q, qv, los, qv, qv, his, bs))
                    } else {
                        Some(format!("({} (({} Int)) (and (<= {} {}) (< {} {}) {}))", q, qv, los, qv, qv, his, bs))
                    }
                }
                QuantDomain::List(xs) => {
                    let k = crate::proof_kernel::atomic_key(xs)?;
                    let len_s = smt_sym(&format!("len_{}", k));
                    let arr_s = smt_sym(&format!("arr_{}", k));
                    let idx_s = format!("{}_idx", qv);
                    let bs = emit_smt_expr(body, &inner_bound)?;
                    let body_with_let = format!("(let (({} (select {} {}))) {})", qv, arr_s, idx_s, bs);
                    if is_forall {
                        Some(format!("({} (({} Int)) (=> (and (<= 0 {}) (< {} {})) {}))", q, idx_s, idx_s, idx_s, len_s, body_with_let))
                    } else {
                        Some(format!("({} (({} Int)) (and (<= 0 {}) (< {} {}) {}))", q, idx_s, idx_s, idx_s, len_s, body_with_let))
                    }
                }
            }
        }
        _ => None,
    }
}

/// Build a standalone SMT-LIB2 script proving `hyps |= goal` (by checking `unsat` on `hyps /\ ~goal`).
pub fn build_smt2_query(hyps: &[Expr], goal: &Expr) -> Option<(String, String)> {
    let empty = BTreeSet::new();
    let mut collector = SmtCollector::default();
    let mut hyp_s = Vec::new();
    for h in hyps {
        if let Some(s) = emit_smt_expr(h, &empty) {
            collector.collect_expr(h, &empty);
            hyp_s.push(s);
        }
    }
    let goal_s = emit_smt_expr(goal, &empty)?;
    collector.collect_expr(goal, &empty);

    let mut out = String::new();
    out.push_str("; ErnosPlain Verification Condition (SMT-LIB2)\n");
    out.push_str("(set-logic ALL)\n");
    for v in &collector.int_vars {
        out.push_str(&format!("(declare-const {} Int)\n", v));
    }
    for lv in &collector.len_vars {
        out.push_str(&format!("(declare-const {} Int)\n", lv));
        out.push_str(&format!("(assert (>= {} 0))\n", lv));
    }
    for av in &collector.arr_vars {
        out.push_str(&format!("(declare-const {} (Array Int Int))\n", av));
    }
    for (uf, arity) in &collector.uf_decls {
        let dom = vec!["Int"; *arity].join(" ");
        out.push_str(&format!("(declare-fun {} ({}) Int)\n", uf, dom));
    }
    for h in &hyp_s {
        out.push_str(&format!("(assert {})\n", h));
    }
    out.push_str(&format!("(assert (not {}))\n", goal_s));
    out.push_str("(check-sat)\n");
    let digest = sha256_hex(out.as_bytes());
    Some((out, digest))
}

/// Run the SMT-LIB2 query against the configured external solver (if available).
pub fn query_smt(mode: SmtMode, hyps: &[Expr], goal: &Expr) -> (SmtOutcome, Option<(String, String)>) {
    let built = build_smt2_query(hyps, goal);
    let Some((ref smt2, ref digest)) = built else {
        return (SmtOutcome::Unknown, None);
    };
    let Some((bin, args)) = resolve_solver_binary(mode) else {
        return (SmtOutcome::Unknown, built);
    };

    let mut child = match Command::new(bin)
        .args(&args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(c) => c,
        Err(_) => return (SmtOutcome::Unknown, built),
    };

    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(smt2.as_bytes());
    }
    let output = match child.wait_with_output() {
        Ok(o) => o,
        Err(_) => return (SmtOutcome::Unknown, built),
    };
    let stdout = String::from_utf8_lossy(&output.stdout);
    let first_line = stdout.lines().next().unwrap_or("").trim();
    match first_line {
        "unsat" => (
            SmtOutcome::Proven {
                solver: bin.to_string(),
                query_sha256: digest.clone(),
            },
            built,
        ),
        "sat" => (
            SmtOutcome::Counterexample {
                solver: bin.to_string(),
                model: stdout.trim().to_string(),
            },
            built,
        ),
        _ => (SmtOutcome::Unknown, built),
    }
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
    fn test_smt2_generation_nonlinear_and_quantifiers() {
        let h1 = parse_cond("x >= 0");
        let h2 = parse_cond("forall i in 0..n: get_list(xs and i) >= 0");
        let goal = parse_cond("x * x >= 0");
        let (smt2, digest) = build_smt2_query(&[h1, h2], &goal).expect("smt2");
        assert!(smt2.contains("(set-logic ALL)"));
        assert!(smt2.contains("(declare-const v_x Int)"));
        assert!(smt2.contains("(declare-const v_arr_xs (Array Int Int))"));
        assert!(smt2.contains("(forall ((v_i Int))"));
        assert!(smt2.contains("(assert (not (>= (* v_x v_x) 0)))"));
        assert_eq!(digest.len(), 64);
    }
}
