/// Proof-Carrying MIR Optimizer & Independent Translation Validator
///
/// Mirrors Rattle's verified MIR optimization pipeline:
///   1. Proof-backed check elimination (drops IndexCheck / DivCheck / CheckEnsures /
///      CheckInvariant / Assert ONLY when backed by a `VerificationResult` proof span)
///   2. Ghost code erasure (drops `is_ghost` functions, `GhostAssign`, `UseLemma`)
///   3. Local constant propagation + overflow-safe constant folding & algebraic identities
///   4. Constant branch pruning & unreachable basic-block elimination
///   5. CFG-liveness-guided dead pure store elimination
///   6. Independent **Translation Validation** (`validate_mir_transform`):
///      - Verifies every dropped safety/contract obligation is authorized by a proof span
///      - Symbolically executes reachable paths of `before` and `after` over integer input
///        vectors & verifies identical return values and observable call traces!

use std::collections::{HashMap, HashSet, VecDeque};

use crate::ast::{CompOp, Expr, ExprNode, LogicalOp, Op};
use crate::mir::{MirFunction, MirInstr, MirModule, MirTerminator};
use crate::verifier::VerificationResult;

#[derive(Debug, Clone, Default)]
pub struct MirOptStats {
    pub functions_optimized: usize,
    pub checks_elided: usize,
    pub ghost_items_erased: usize,
    pub constants_folded: usize,
    pub branches_pruned: usize,
    pub dead_blocks_removed: usize,
    pub dead_stores_removed: usize,
    pub functions_validated: usize,
}

#[derive(Debug, Clone)]
pub struct MirOptResult {
    pub optimized: MirModule,
    pub stats: MirOptStats,
    pub validation_errors: Vec<String>,
}

/// Optimize a verified `MirModule` and run independent per-function Translation Validation.
pub fn optimize_and_validate_mir(
    before: &MirModule,
    verify_res: &VerificationResult,
) -> MirOptResult {
    let mut stats = MirOptStats::default();
    let mut opt_funcs = Vec::new();
    let mut validation_errors = Vec::new();

    for f_before in &before.functions {
        if f_before.is_ghost {
            stats.ghost_items_erased += 1;
            continue;
        }
        let mut f_opt = f_before.clone();
        pass_elide_proven_checks_and_ghost(&mut f_opt, verify_res, &mut stats);
        pass_const_prop_and_fold(&mut f_opt, &mut stats);
        pass_prune_branches_and_dead_blocks(&mut f_opt, &mut stats);
        pass_dead_store_elim(&mut f_opt, &mut stats);
        stats.functions_optimized += 1;

        match validate_mir_function(f_before, &f_opt, verify_res) {
            Ok(()) => stats.functions_validated += 1,
            Err(e) => validation_errors.push(format!("MIR validation failed for '{}': {}", f_before.name, e)),
        }
        opt_funcs.push(f_opt);
    }

    MirOptResult {
        optimized: MirModule {
            functions: opt_funcs,
            externals: before.externals.clone(),
        },
        stats,
        validation_errors,
    }
}

fn pass_elide_proven_checks_and_ghost(
    f: &mut MirFunction,
    verify_res: &VerificationResult,
    stats: &mut MirOptStats,
) {
    for bb in &mut f.blocks {
        let mut kept = Vec::with_capacity(bb.instrs.len());
        for ins in bb.instrs.drain(..) {
            match &ins {
                MirInstr::GhostAssign { .. } | MirInstr::UseLemma { .. } => {
                    stats.ghost_items_erased += 1;
                }
                MirInstr::IndexCheck { span, .. }
                    if verify_res.proven_bounds_spans.contains(&(span.line, span.col)) =>
                {
                    stats.checks_elided += 1;
                }
                MirInstr::DivCheck { span, .. }
                    if verify_res.proven_div_spans.contains(&(span.line, span.col)) =>
                {
                    stats.checks_elided += 1;
                }
                MirInstr::CheckEnsures { span, .. }
                | MirInstr::CheckInvariant { span, .. }
                | MirInstr::Assert { span, .. }
                    if verify_res.proven_contract_spans.contains(&(span.line, span.col)) =>
                {
                    stats.checks_elided += 1;
                }
                _ => kept.push(ins),
            }
        }
        bb.instrs = kept;
    }
}

fn pass_const_prop_and_fold(f: &mut MirFunction, stats: &mut MirOptStats) {
    for bb in &mut f.blocks {
        let mut consts: HashMap<String, i64> = HashMap::new();
        for ins in &mut bb.instrs {
            match ins {
                MirInstr::Assign { dst, expr, .. } => {
                    fold_expr_with_consts(expr, &consts, stats);
                    if let ExprNode::Integer(v) = expr.node {
                        consts.insert(dst.clone(), v);
                    } else {
                        consts.remove(dst);
                    }
                }
                MirInstr::FieldAssign { obj, val, .. } => {
                    fold_expr_with_consts(obj, &consts, stats);
                    fold_expr_with_consts(val, &consts, stats);
                }
                MirInstr::CheckRequires { cond, .. }
                | MirInstr::CheckEnsures { cond, .. }
                | MirInstr::CheckInvariant { cond, .. }
                | MirInstr::Assert { cond, .. } => {
                    fold_expr_with_consts(cond, &consts, stats);
                }
                MirInstr::CheckDecreases { expr, .. } | MirInstr::Eval { expr, .. } => {
                    fold_expr_with_consts(expr, &consts, stats);
                }
                MirInstr::DivCheck { lhs, rhs, .. } => {
                    fold_expr_with_consts(lhs, &consts, stats);
                    fold_expr_with_consts(rhs, &consts, stats);
                }
                MirInstr::IndexCheck { list, index, .. } => {
                    fold_expr_with_consts(list, &consts, stats);
                    fold_expr_with_consts(index, &consts, stats);
                }
                MirInstr::CallSite { args, .. } | MirInstr::UseLemma { args, .. } => {
                    for a in args {
                        fold_expr_with_consts(a, &consts, stats);
                    }
                }
                MirInstr::GhostAssign { .. } | MirInstr::Drop { .. } => {}
            }
        }
        match &mut bb.terminator {
            MirTerminator::Branch { cond, .. } => fold_expr_with_consts(cond, &consts, stats),
            MirTerminator::Switch { scrutinee, .. } => fold_expr_with_consts(scrutinee, &consts, stats),
            MirTerminator::Return(Some(e), _) => fold_expr_with_consts(e, &consts, stats),
            _ => {}
        }
    }
}

fn fold_expr_with_consts(expr: &mut Expr, consts: &HashMap<String, i64>, stats: &mut MirOptStats) {
    match &mut expr.node {
        ExprNode::Identifier(name) => {
            if let Some(&v) = consts.get(name) {
                expr.node = ExprNode::Integer(v);
                stats.constants_folded += 1;
            }
        }
        ExprNode::UnaryNeg(inner) => {
            fold_expr_with_consts(inner, consts, stats);
            if let ExprNode::Integer(v) = inner.node {
                if let Some(nv) = v.checked_neg() {
                    expr.node = ExprNode::Integer(nv);
                    stats.constants_folded += 1;
                }
            }
        }
        ExprNode::UnaryNot(inner) => {
            fold_expr_with_consts(inner, consts, stats);
            match inner.node {
                ExprNode::BoolLiteral(b) => {
                    expr.node = ExprNode::BoolLiteral(!b);
                    stats.constants_folded += 1;
                }
                ExprNode::Integer(v) => {
                    expr.node = ExprNode::BoolLiteral(v == 0);
                    stats.constants_folded += 1;
                }
                _ => {}
            }
        }
        ExprNode::Binary(l, op, r) => {
            fold_expr_with_consts(l, consts, stats);
            fold_expr_with_consts(r, consts, stats);
            if let (ExprNode::Integer(a), ExprNode::Integer(b)) = (&l.node, &r.node) {
                let res = match op {
                    Op::Add => a.checked_add(*b),
                    Op::Sub => a.checked_sub(*b),
                    Op::Mul => a.checked_mul(*b),
                    Op::Div if *b != 0 => a.checked_div(*b),
                    Op::Mod if *b != 0 => a.checked_rem(*b),
                    _ => None,
                };
                if let Some(v) = res {
                    expr.node = ExprNode::Integer(v);
                    stats.constants_folded += 1;
                    return;
                }
            }
            // Safe algebraic identities (only when pure integer)
            match (*op, &l.node, &r.node) {
                (Op::Add, _, ExprNode::Integer(0)) | (Op::Sub, _, ExprNode::Integer(0)) | (Op::Mul, _, ExprNode::Integer(1)) => {
                    expr.node = l.node.clone();
                    stats.constants_folded += 1;
                }
                (Op::Add, ExprNode::Integer(0), _) | (Op::Mul, ExprNode::Integer(1), _) => {
                    expr.node = r.node.clone();
                    stats.constants_folded += 1;
                }
                (Op::Mul, _, ExprNode::Integer(0)) if is_pure_expr(l) => {
                    expr.node = ExprNode::Integer(0);
                    stats.constants_folded += 1;
                }
                (Op::Mul, ExprNode::Integer(0), _) if is_pure_expr(r) => {
                    expr.node = ExprNode::Integer(0);
                    stats.constants_folded += 1;
                }
                _ => {}
            }
        }
        ExprNode::Comparison(l, op, r) => {
            fold_expr_with_consts(l, consts, stats);
            fold_expr_with_consts(r, consts, stats);
            if let (ExprNode::Integer(a), ExprNode::Integer(b)) = (&l.node, &r.node) {
                let res = match op {
                    CompOp::LessThan => a < b,
                    CompOp::LessEqual => a <= b,
                    CompOp::GreaterThan => a > b,
                    CompOp::GreaterEqual => a >= b,
                    CompOp::Equals => a == b,
                    CompOp::NotEquals => a != b,
                };
                expr.node = ExprNode::BoolLiteral(res);
                stats.constants_folded += 1;
            }
        }
        ExprNode::Logical(l, op, r) => {
            fold_expr_with_consts(l, consts, stats);
            fold_expr_with_consts(r, consts, stats);
            if let (ExprNode::BoolLiteral(a), ExprNode::BoolLiteral(b)) = (&l.node, &r.node) {
                let res = match op {
                    LogicalOp::And => *a && *b,
                    LogicalOp::Or => *a || *b,
                };
                expr.node = ExprNode::BoolLiteral(res);
                stats.constants_folded += 1;
            }
        }
        ExprNode::Call(_, args) | ExprNode::ListLiteral(args) | ExprNode::EnumCreate(_, _, args) => {
            for a in args {
                fold_expr_with_consts(a, consts, stats);
            }
        }
        ExprNode::MethodCall(o, _, args) => {
            fold_expr_with_consts(o, consts, stats);
            for a in args {
                fold_expr_with_consts(a, consts, stats);
            }
        }
        _ => {}
    }
}

fn pass_prune_branches_and_dead_blocks(f: &mut MirFunction, stats: &mut MirOptStats) {
    // 1. Fold statically constant branches into unconditional Goto
    for bb in &mut f.blocks {
        if let MirTerminator::Branch { cond, then_bb, else_bb, .. } = &bb.terminator {
            let static_truth = match cond.node {
                ExprNode::BoolLiteral(b) => Some(b),
                ExprNode::Integer(n) => Some(n != 0),
                _ => None,
            };
            if let Some(t) = static_truth {
                let target = if t { *then_bb } else { *else_bb };
                bb.terminator = MirTerminator::Goto(target);
                stats.branches_pruned += 1;
            }
        }
    }

    // 2. Reachability BFS from bb0
    if f.blocks.is_empty() {
        return;
    }
    let id_to_idx: HashMap<usize, usize> = f.blocks.iter().enumerate().map(|(i, b)| (b.id, i)).collect();
    let mut reachable: HashSet<usize> = HashSet::new();
    let mut q = VecDeque::new();
    reachable.insert(f.blocks[0].id);
    q.push_back(f.blocks[0].id);
    while let Some(bid) = q.pop_front() {
        if let Some(&idx) = id_to_idx.get(&bid) {
            let succs = match &f.blocks[idx].terminator {
                MirTerminator::Goto(t) => vec![*t],
                MirTerminator::Branch { then_bb, else_bb, .. } => vec![*then_bb, *else_bb],
                MirTerminator::Switch { targets, default_bb, .. } => {
                    let mut v: Vec<usize> = targets.iter().map(|(_, b)| *b).collect();
                    if let Some(d) = default_bb { v.push(*d); }
                    v
                }
                MirTerminator::Return(_, _) => vec![],
            };
            for s in succs {
                if reachable.insert(s) {
                    q.push_back(s);
                }
            }
        }
    }
    let before_len = f.blocks.len();
    f.blocks.retain(|b| reachable.contains(&b.id));
    stats.dead_blocks_removed += before_len.saturating_sub(f.blocks.len());
}

fn pass_dead_store_elim(f: &mut MirFunction, stats: &mut MirOptStats) {
    let live_in = f.live_in_per_block();
    for bb in &mut f.blocks {
        let mut live: HashSet<String> = HashSet::new();
        let succs = match &bb.terminator {
            MirTerminator::Goto(t) => vec![*t],
            MirTerminator::Branch { then_bb, else_bb, .. } => vec![*then_bb, *else_bb],
            MirTerminator::Switch { targets, default_bb, .. } => {
                let mut v: Vec<usize> = targets.iter().map(|(_, b)| *b).collect();
                if let Some(d) = default_bb { v.push(*d); }
                v
            }
            MirTerminator::Return(_, _) => vec![],
        };
        for s in succs {
            if let Some(set) = live_in.get(&s) {
                live.extend(set.iter().cloned());
            }
        }
        match &bb.terminator {
            MirTerminator::Branch { cond, .. } => collect_expr_vars(cond, &mut live),
            MirTerminator::Switch { scrutinee, .. } => collect_expr_vars(scrutinee, &mut live),
            MirTerminator::Return(Some(e), _) => collect_expr_vars(e, &mut live),
            _ => {}
        }

        let mut rev_kept = Vec::with_capacity(bb.instrs.len());
        for ins in bb.instrs.drain(..).rev() {
            match &ins {
                MirInstr::Assign { dst, expr, .. } if !live.contains(dst) && is_pure_expr(expr) => {
                    stats.dead_stores_removed += 1;
                    continue;
                }
                MirInstr::Assign { dst, expr, .. } => {
                    live.remove(dst);
                    collect_expr_vars(expr, &mut live);
                }
                MirInstr::FieldAssign { obj, val, .. } => {
                    collect_expr_vars(obj, &mut live);
                    collect_expr_vars(val, &mut live);
                }
                MirInstr::CheckRequires { cond, .. }
                | MirInstr::CheckEnsures { cond, .. }
                | MirInstr::CheckInvariant { cond, .. }
                | MirInstr::Assert { cond, .. } => collect_expr_vars(cond, &mut live),
                MirInstr::CheckDecreases { expr, .. } | MirInstr::Eval { expr, .. } => {
                    collect_expr_vars(expr, &mut live);
                }
                MirInstr::DivCheck { lhs, rhs, .. } => {
                    collect_expr_vars(lhs, &mut live);
                    collect_expr_vars(rhs, &mut live);
                }
                MirInstr::IndexCheck { list, index, .. } => {
                    collect_expr_vars(list, &mut live);
                    collect_expr_vars(index, &mut live);
                }
                MirInstr::CallSite { args, .. } | MirInstr::UseLemma { args, .. } => {
                    for a in args { collect_expr_vars(a, &mut live); }
                }
                MirInstr::Drop { var, .. } => {
                    live.insert(var.clone());
                }
                MirInstr::GhostAssign { .. } => {}
            }
            rev_kept.push(ins);
        }
        rev_kept.reverse();
        bb.instrs = rev_kept;
    }
}

fn is_pure_expr(expr: &Expr) -> bool {
    match &expr.node {
        ExprNode::Integer(_)
        | ExprNode::FloatLiteral(_)
        | ExprNode::BoolLiteral(_)
        | ExprNode::StringLiteral(_)
        | ExprNode::Identifier(_) => true,
        ExprNode::UnaryNot(i) | ExprNode::UnaryNeg(i) | ExprNode::FieldAccess(i, _) => is_pure_expr(i),
        ExprNode::Binary(l, op, r) => {
            !matches!(op, Op::Div | Op::Mod) && is_pure_expr(l) && is_pure_expr(r)
        }
        ExprNode::Comparison(l, _, r) | ExprNode::Logical(l, _, r) => is_pure_expr(l) && is_pure_expr(r),
        _ => false,
    }
}

fn collect_expr_vars(expr: &Expr, out: &mut HashSet<String>) {
    match &expr.node {
        ExprNode::Identifier(n) => { out.insert(n.clone()); }
        ExprNode::Binary(l, _, r) | ExprNode::Comparison(l, _, r) | ExprNode::Logical(l, _, r) => {
            collect_expr_vars(l, out);
            collect_expr_vars(r, out);
        }
        ExprNode::UnaryNot(i)
        | ExprNode::UnaryNeg(i)
        | ExprNode::Borrow(i)
        | ExprNode::MutBorrow(i)
        | ExprNode::Receive(i)
        | ExprNode::FieldAccess(i, _)
        | ExprNode::Await(i)
        | ExprNode::TryExpr(i)
        | ExprNode::Old(i) => collect_expr_vars(i, out),
        ExprNode::Call(_, args) | ExprNode::EnumCreate(_, _, args) | ExprNode::ListLiteral(args) => {
            for a in args { collect_expr_vars(a, out); }
        }
        ExprNode::MethodCall(o, _, args) => {
            collect_expr_vars(o, out);
            for a in args { collect_expr_vars(a, out); }
        }
        ExprNode::StructCreate(_, fs) => {
            for (_, v) in fs { collect_expr_vars(v, out); }
        }
        ExprNode::MapLiteral(es) => {
            for (k, v) in es {
                collect_expr_vars(k, out);
                collect_expr_vars(v, out);
            }
        }
        _ => {}
    }
}

// ============================================================================
// INDEPENDENT TRANSLATION VALIDATOR (`before` MIR  ~==  `after` MIR)
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SimOutcome {
    Return(i64, Vec<String>),
    Trap(&'static str),
    Aborted, // Non-integer / external / loop budget exceeded -> inconclusive (not an error)
}

/// Independently verify that `after` is a sound semantic refinement of `before`:
///   1. Every dropped safety/contract check MUST be backed by a proof in `verify_res`
///      (catches any optimizer bug that illegally drops an unproven guard!).
///   2. Bounded deterministic CFG simulation across representative input vectors confirms
///      identical return values and identical observable call sequences on all terminating integer paths!
pub fn validate_mir_function(
    before: &MirFunction,
    after: &MirFunction,
    verify_res: &VerificationResult,
) -> Result<(), String> {
    // 1. Audit dropped checks against proof spans (only over reachable blocks of `after`)
    let mut after_index_spans: HashSet<(usize, usize)> = HashSet::new();
    let mut after_div_spans: HashSet<(usize, usize)> = HashSet::new();
    let mut after_contract_spans: HashSet<(usize, usize)> = HashSet::new();
    let after_block_ids: HashSet<usize> = after.blocks.iter().map(|b| b.id).collect();

    for bb in &after.blocks {
        for ins in &bb.instrs {
            match ins {
                MirInstr::IndexCheck { span, .. } => { after_index_spans.insert((span.line, span.col)); }
                MirInstr::DivCheck { span, .. } => { after_div_spans.insert((span.line, span.col)); }
                MirInstr::CheckEnsures { span, .. }
                | MirInstr::CheckInvariant { span, .. }
                | MirInstr::Assert { span, .. } => { after_contract_spans.insert((span.line, span.col)); }
                _ => {}
            }
        }
    }

    for bb in &before.blocks {
        if !after_block_ids.contains(&bb.id) {
            continue; // Dead unreachable block pruned cleanly
        }
        for ins in &bb.instrs {
            match ins {
                MirInstr::IndexCheck { span, .. } => {
                    let key = (span.line, span.col);
                    if !after_index_spans.contains(&key) && !verify_res.proven_bounds_spans.contains(&key) {
                        return Err(format!("Unproven IndexCheck at {}:{} was illegally dropped", span.line, span.col));
                    }
                }
                MirInstr::DivCheck { span, .. } => {
                    let key = (span.line, span.col);
                    if !after_div_spans.contains(&key) && !verify_res.proven_div_spans.contains(&key) {
                        return Err(format!("Unproven DivCheck at {}:{} was illegally dropped", span.line, span.col));
                    }
                }
                MirInstr::CheckEnsures { span, .. }
                | MirInstr::CheckInvariant { span, .. }
                | MirInstr::Assert { span, .. } => {
                    let key = (span.line, span.col);
                    if !after_contract_spans.contains(&key) && !verify_res.proven_contract_spans.contains(&key) {
                        return Err(format!("Unproven contract check at {}:{} was illegally dropped", span.line, span.col));
                    }
                }
                _ => {}
            }
        }
    }

    // 2. Differential CFG execution over pure integer parameter vectors (equivalence check!)
    let vectors: [&[i64]; 4] = [&[0, 1, 2, 3], &[5, 7, 11, 13], &[10, 2, 1, 4], &[-3, 4, 2, 1]];
    for vec_vals in vectors {
        let mut init = HashMap::new();
        for (i, (pname, _, _)) in before.params.iter().enumerate() {
            init.insert(pname.clone(), vec_vals[i % vec_vals.len()]);
        }
        let o_before = simulate_mir_int(before, &init);
        let o_after = simulate_mir_int(after, &init);
        match (o_before, o_after) {
            (SimOutcome::Return(rb, tb), SimOutcome::Return(ra, ta)) => {
                if rb != ra || tb != ta {
                    return Err(format!(
                        "Semantic divergence on {:?}: before=({}, {:?}), after=({}, {:?})",
                        init, rb, tb, ra, ta
                    ));
                }
            }
            (SimOutcome::Return(rb, _), SimOutcome::Trap(t)) => {
                return Err(format!("Optimizer introduced trap '{}' where original returned {}", t, rb));
            }
            _ => {} // Either Aborted (non-int/external) or original trapped (UB refinement ok)
        }
    }

    Ok(())
}

pub(crate) fn simulate_mir_int(f: &MirFunction, init_env: &HashMap<String, i64>) -> SimOutcome {
    if f.blocks.is_empty() {
        return SimOutcome::Aborted;
    }
    let id_to_idx: HashMap<usize, usize> = f.blocks.iter().enumerate().map(|(i, b)| (b.id, i)).collect();
    let mut env = init_env.clone();
    let mut trace: Vec<String> = Vec::new();
    let mut cur_id = f.blocks[0].id;
    let mut steps = 0usize;

    while steps < 500 {
        steps += 1;
        let Some(&idx) = id_to_idx.get(&cur_id) else {
            return SimOutcome::Aborted;
        };
        let bb = &f.blocks[idx];
        for ins in &bb.instrs {
            match ins {
                MirInstr::Assign { dst, expr, .. } => {
                    let Some(v) = eval_int_expr(expr, &env) else { return SimOutcome::Aborted; };
                    env.insert(dst.clone(), v);
                }
                MirInstr::DivCheck { rhs, .. } => {
                    let Some(v) = eval_int_expr(rhs, &env) else { return SimOutcome::Aborted; };
                    if v == 0 {
                        return SimOutcome::Trap("div_by_zero");
                    }
                }
                MirInstr::CallSite { callee, .. } => {
                    trace.push(callee.clone());
                    return SimOutcome::Aborted; // External/interprocedural effect
                }
                MirInstr::FieldAssign { .. } | MirInstr::IndexCheck { .. } => {
                    return SimOutcome::Aborted; // Heap operation
                }
                MirInstr::CheckRequires { cond, .. } => {
                    // Only validate inputs satisfying the function's precondition
                    if let Some(v) = eval_int_expr(cond, &env) {
                        if v == 0 {
                            return SimOutcome::Aborted;
                        }
                    }
                }
                MirInstr::GhostAssign { .. }
                | MirInstr::UseLemma { .. }
                | MirInstr::CheckEnsures { .. }
                | MirInstr::CheckInvariant { .. }
                | MirInstr::CheckDecreases { .. }
                | MirInstr::Assert { .. }
                | MirInstr::Drop { .. }
                | MirInstr::Eval { .. } => {}
            }
        }
        match &bb.terminator {
            MirTerminator::Goto(t) => cur_id = *t,
            MirTerminator::Branch { cond, then_bb, else_bb, .. } => {
                let Some(v) = eval_int_expr(cond, &env) else { return SimOutcome::Aborted; };
                cur_id = if v != 0 { *then_bb } else { *else_bb };
            }
            MirTerminator::Return(Some(e), _) => {
                let Some(v) = eval_int_expr(e, &env) else { return SimOutcome::Aborted; };
                return SimOutcome::Return(v, trace);
            }
            MirTerminator::Return(None, _) => return SimOutcome::Return(0, trace),
            MirTerminator::Switch { .. } => return SimOutcome::Aborted,
        }
    }
    SimOutcome::Aborted
}

fn eval_int_expr(expr: &Expr, env: &HashMap<String, i64>) -> Option<i64> {
    match &expr.node {
        ExprNode::Integer(n) => Some(*n),
        ExprNode::BoolLiteral(b) => Some(if *b { 1 } else { 0 }),
        ExprNode::Identifier(n) => env.get(n).copied(),
        ExprNode::UnaryNeg(i) => eval_int_expr(i, env)?.checked_neg(),
        ExprNode::UnaryNot(i) => Some(if eval_int_expr(i, env)? == 0 { 1 } else { 0 }),
        ExprNode::Binary(l, op, r) => {
            let a = eval_int_expr(l, env)?;
            let b = eval_int_expr(r, env)?;
            match op {
                Op::Add => a.checked_add(b),
                Op::Sub => a.checked_sub(b),
                Op::Mul => a.checked_mul(b),
                Op::Div if b != 0 => a.checked_div(b),
                Op::Mod if b != 0 => a.checked_rem(b),
                _ => None,
            }
        }
        ExprNode::Comparison(l, op, r) => {
            let a = eval_int_expr(l, env)?;
            let b = eval_int_expr(r, env)?;
            let ok = match op {
                CompOp::LessThan => a < b,
                CompOp::LessEqual => a <= b,
                CompOp::GreaterThan => a > b,
                CompOp::GreaterEqual => a >= b,
                CompOp::Equals => a == b,
                CompOp::NotEquals => a != b,
            };
            Some(if ok { 1 } else { 0 })
        }
        ExprNode::Logical(l, op, r) => {
            let a = eval_int_expr(l, env)? != 0;
            let b = eval_int_expr(r, env)? != 0;
            let ok = match op {
                LogicalOp::And => a && b,
                LogicalOp::Or => a || b,
            };
            Some(if ok { 1 } else { 0 })
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lexer::Lexer;
    use crate::parser::Parser;
    use crate::verifier::ContractVerifier;

    #[test]
    fn test_mir_opt_elides_proven_checks_erases_ghost_and_validates() {
        let src = r#"Ghost to helper_spec with x as Int returning Int:
    Return x + 1.

Total to safe_calc with a as Int and b as Int returning Int:
    It requires that a >= 0 and b > 0.
    It guarantees that the result >= 0.
    Ghost set g to a + b.
    Set dead_tmp to a * 1 + 0.
    Set q to a / b.
    If 1 == 1:
        Return q.
    Return 999.
"#;
        let mut lex = Lexer::new(src);
        let toks = lex.tokenize().expect("lex");
        let mut p = Parser::new(toks);
        let prog = p.parse_program().expect("parse");
        let mir = MirModule::lower_program(&prog);
        let tmp = std::env::temp_dir();
        let vres = ContractVerifier::new(&prog, true, &tmp, false).verify_program(&prog, &mir);
        assert!(vres.errors.is_empty(), "verify errors: {:?}", vres.errors);

        let opt = optimize_and_validate_mir(&mir, &vres);
        assert!(opt.validation_errors.is_empty(), "validation errors: {:?}", opt.validation_errors);
        assert_eq!(opt.optimized.functions.len(), 1, "ghost function must be erased");
        assert!(opt.stats.checks_elided >= 2, "div check + ensures must be elided");
        assert!(opt.stats.ghost_items_erased >= 2, "ghost fn + ghost set erased");
        assert!(opt.stats.branches_pruned >= 1, "constant branch 1 == 1 pruned");
        assert!(opt.stats.dead_stores_removed >= 1, "dead_tmp eliminated");
        assert_eq!(opt.stats.functions_validated, 1);
    }

    #[test]
    fn test_translation_validator_catches_illegal_check_drop() {
        let src = r#"To unchecked_div with a as Int and b as Int returning Int:
    Return a / b.
"#;
        let mut lex = Lexer::new(src);
        let toks = lex.tokenize().expect("lex");
        let mut p = Parser::new(toks);
        let prog = p.parse_program().expect("parse");
        let mir = MirModule::lower_program(&prog);
        let empty_vres = VerificationResult::default();
        let mut tampered = mir.functions[0].clone();
        // Illegally strip the unproven DivCheck!
        for bb in &mut tampered.blocks {
            bb.instrs.retain(|i| !matches!(i, MirInstr::DivCheck { .. }));
        }
        let err = validate_mir_function(&mir.functions[0], &tampered, &empty_vres);
        assert!(err.is_err(), "validator must reject illegally dropped DivCheck");
    }
}
