/// Lightweight Typed Mid-Level IR (MIR) for ErnosPlain
///
/// Inspired by Rattle's MIR-centric verification pipeline, this module lowers
/// validated AST functions/methods into an explicit Basic-Block CFG carrying:
///   - opaque function contract headers (`requires`, `ensures`, `decreases`, `is_total`)
///   - explicit verification obligations (preconditions, postconditions, loop invariants,
///     termination measures, division-by-zero checks, list bounds checks)
///   - Polonius-style CFG backward liveness analysis
///   - deterministic `--emit-mir` inspection output

use std::collections::{BTreeSet, HashMap, HashSet};

use crate::ast::{
    CompOp, Expr, ExprNode, Function, LogicalOp, MethodDef, Op, Program, Span,
    Stmt, StmtNode, TypeAnnotation,
};

#[derive(Debug, Clone)]
pub enum MirInstr {
    Assign { dst: String, expr: Expr, span: Span },
    GhostAssign { dst: String, expr: Expr, span: Span },
    FieldAssign { obj: Expr, field: String, val: Expr, span: Span },
    CheckRequires { cond: Expr, span: Span },
    CheckEnsures { cond: Expr, span: Span },
    CheckInvariant { cond: Expr, span: Span },
    CheckDecreases { expr: Expr, span: Span },
    Assert { cond: Expr, span: Span },
    UseLemma { lemma: String, args: Vec<Expr>, span: Span },
    DivCheck { lhs: Expr, rhs: Expr, is_mod: bool, span: Span },
    IndexCheck { list: Expr, index: Expr, span: Span },
    CallSite { callee: String, args: Vec<Expr>, span: Span },
    Drop { var: String, span: Span },
    Eval { expr: Expr, span: Span },
}

#[derive(Debug, Clone)]
pub enum MirTerminator {
    Goto(usize),
    Branch { cond: Expr, then_bb: usize, else_bb: usize, span: Span },
    Switch { scrutinee: Expr, targets: Vec<(String, usize)>, default_bb: Option<usize> },
    Return(Option<Expr>, Span),
}

#[derive(Debug, Clone)]
pub struct MirBlock {
    pub id: usize,
    pub label: String,
    pub instrs: Vec<MirInstr>,
    pub terminator: MirTerminator,
}

#[derive(Debug, Clone)]
pub struct MirFunction {
    pub name: String,
    pub params: Vec<(String, bool, Option<TypeAnnotation>)>,
    pub return_type: Option<TypeAnnotation>,
    pub is_total: bool,
    pub is_ghost: bool,
    pub is_nogc: bool,
    pub requires: Vec<(Expr, Span)>,
    pub ensures: Vec<(Expr, Span)>,
    pub decreases: Option<(Expr, Span)>,
    pub blocks: Vec<MirBlock>,
    pub direct_callees: BTreeSet<String>,
}

#[derive(Debug, Clone)]
pub struct MirExternal {
    pub name: String,
    pub params: Vec<(String, bool, Option<TypeAnnotation>)>,
    pub return_type: Option<TypeAnnotation>,
    pub is_trusted: bool,
    pub requires: Vec<(Expr, Span)>,
    pub ensures: Vec<(Expr, Span)>,
}

#[derive(Debug, Clone)]
pub struct MirModule {
    pub functions: Vec<MirFunction>,
    pub externals: Vec<MirExternal>,
}

impl MirModule {
    pub fn lower_program(program: &Program) -> Self {
        let mut functions = Vec::new();
        for f in &program.functions {
            functions.push(lower_function(f));
        }
        for md in &program.method_defs {
            functions.push(lower_method(md));
        }
        for ti in &program.trait_impls {
            for m in &ti.methods {
                let mut cloned = m.clone();
                cloned.name = format!("{}_{}", ti.for_type, m.name);
                functions.push(lower_function(&cloned));
            }
        }
        let mut externals = Vec::new();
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
            externals.push(MirExternal {
                name: ext.name.clone(),
                params: ext.params.clone(),
                return_type: ext.return_type.clone(),
                is_trusted: ext.is_trusted,
                requires: reqs,
                ensures: enss,
            });
        }
        Self { functions, externals }
    }

    pub fn dump(&self) -> String {
        let mut out = String::new();
        out.push_str("; ErnosPlain Typed MIR\n");
        for ext in &self.externals {
            let trust = if ext.is_trusted { "trusted " } else { "untrusted " };
            out.push_str(&format!("{}extern fn {}(", trust, ext.name));
            for (i, (p, b, t)) in ext.params.iter().enumerate() {
                if i > 0 { out.push_str(", "); }
                if *b { out.push_str("borrow "); }
                out.push_str(p);
                if let Some(ty) = t { out.push_str(&format!(": {:?}", ty)); }
            }
            out.push(')');
            if let Some(rt) = &ext.return_type { out.push_str(&format!(" -> {:?}", rt)); }
            out.push('\n');
            for (r, _) in &ext.requires {
                out.push_str(&format!("  requires {}\n", fmt_expr(r)));
            }
            for (e, _) in &ext.ensures {
                out.push_str(&format!("  ensures  {}\n", fmt_expr(e)));
            }
        }
        for f in &self.functions {
            let mut mods = String::new();
            if f.is_ghost { mods.push_str("ghost "); }
            if f.is_nogc { mods.push_str("nogc "); }
            if f.is_total { mods.push_str("total "); }
            out.push_str(&format!("\n{}fn {}(", mods, f.name));
            for (i, (p, b, t)) in f.params.iter().enumerate() {
                if i > 0 { out.push_str(", "); }
                if *b { out.push_str("borrow "); }
                out.push_str(p);
                if let Some(ty) = t { out.push_str(&format!(": {:?}", ty)); }
            }
            out.push(')');
            if let Some(rt) = &f.return_type { out.push_str(&format!(" -> {:?}", rt)); }
            out.push_str(" {\n");
            for (r, _) in &f.requires {
                out.push_str(&format!("  @requires {}\n", fmt_expr(r)));
            }
            for (e, _) in &f.ensures {
                out.push_str(&format!("  @ensures  {}\n", fmt_expr(e)));
            }
            if let Some((d, _)) = &f.decreases {
                out.push_str(&format!("  @decreases {}\n", fmt_expr(d)));
            }
            for bb in &f.blocks {
                out.push_str(&format!("  bb{} ({}):\n", bb.id, bb.label));
                for ins in &bb.instrs {
                    match ins {
                        MirInstr::Assign { dst, expr, .. } => {
                            out.push_str(&format!("    {} = {}\n", dst, fmt_expr(expr)));
                        }
                        MirInstr::GhostAssign { dst, expr, .. } => {
                            out.push_str(&format!("    ghost {} = {}\n", dst, fmt_expr(expr)));
                        }
                        MirInstr::FieldAssign { obj, field, val, .. } => {
                            out.push_str(&format!("    {}.{} = {}\n", fmt_expr(obj), field, fmt_expr(val)));
                        }
                        MirInstr::CheckRequires { cond, .. } => {
                            out.push_str(&format!("    assert_requires {}\n", fmt_expr(cond)));
                        }
                        MirInstr::CheckEnsures { cond, .. } => {
                            out.push_str(&format!("    assert_ensures  {}\n", fmt_expr(cond)));
                        }
                        MirInstr::CheckInvariant { cond, .. } => {
                            out.push_str(&format!("    assert_invariant {}\n", fmt_expr(cond)));
                        }
                        MirInstr::CheckDecreases { expr, .. } => {
                            out.push_str(&format!("    check_decreases {}\n", fmt_expr(expr)));
                        }
                        MirInstr::Assert { cond, .. } => {
                            out.push_str(&format!("    assert {}\n", fmt_expr(cond)));
                        }
                        MirInstr::UseLemma { lemma, args, .. } => {
                            let a: Vec<String> = args.iter().map(fmt_expr).collect();
                            out.push_str(&format!("    by {}({})\n", lemma, a.join(", ")));
                        }
                        MirInstr::DivCheck { rhs, is_mod, .. } => {
                            let op = if *is_mod { "%" } else { "/" };
                            out.push_str(&format!("    check_nonzero({}) ; for '{}'\n", fmt_expr(rhs), op));
                        }
                        MirInstr::IndexCheck { list, index, .. } => {
                            out.push_str(&format!("    check_bounds({}, {})\n", fmt_expr(list), fmt_expr(index)));
                        }
                        MirInstr::CallSite { callee, args, .. } => {
                            let a: Vec<String> = args.iter().map(fmt_expr).collect();
                            out.push_str(&format!("    call {}({})\n", callee, a.join(", ")));
                        }
                        MirInstr::Drop { var, .. } => {
                            out.push_str(&format!("    drop {}\n", var));
                        }
                        MirInstr::Eval { expr, .. } => {
                            out.push_str(&format!("    eval {}\n", fmt_expr(expr)));
                        }
                    }
                }
                match &bb.terminator {
                    MirTerminator::Goto(t) => out.push_str(&format!("    goto bb{}\n", t)),
                    MirTerminator::Branch { cond, then_bb, else_bb, .. } => {
                        out.push_str(&format!("    branch {} ? bb{} : bb{}\n", fmt_expr(cond), then_bb, else_bb));
                    }
                    MirTerminator::Switch { scrutinee, targets, default_bb } => {
                        let ts: Vec<String> = targets.iter().map(|(p, b)| format!("{}->bb{}", p, b)).collect();
                        out.push_str(&format!("    switch {} [{}]", fmt_expr(scrutinee), ts.join(", ")));
                        if let Some(d) = default_bb { out.push_str(&format!(" default bb{}", d)); }
                        out.push('\n');
                    }
                    MirTerminator::Return(Some(e), _) => {
                        out.push_str(&format!("    return {}\n", fmt_expr(e)));
                    }
                    MirTerminator::Return(None, _) => {
                        out.push_str("    return\n");
                    }
                }
            }
            out.push_str("}\n");
        }
        out
    }
}

impl MirFunction {
    /// Compute backward live-variable sets at entry of every basic block (Polonius-style CFG liveness).
    pub fn live_in_per_block(&self) -> HashMap<usize, HashSet<String>> {
        let mut live_in: HashMap<usize, HashSet<String>> = HashMap::new();
        let mut live_out: HashMap<usize, HashSet<String>> = HashMap::new();
        for bb in &self.blocks {
            live_in.insert(bb.id, HashSet::new());
            live_out.insert(bb.id, HashSet::new());
        }
        let mut changed = true;
        let mut iters = 0;
        while changed && iters < 64 {
            changed = false;
            iters += 1;
            for bb in self.blocks.iter().rev() {
                let mut out_set: HashSet<String> = HashSet::new();
                for succ in successors(&bb.terminator) {
                    if let Some(s_in) = live_in.get(&succ) {
                        out_set.extend(s_in.iter().cloned());
                    }
                }
                let mut in_set = out_set.clone();
                match &bb.terminator {
                    MirTerminator::Branch { cond, .. } => collect_vars_expr(cond, &mut in_set),
                    MirTerminator::Switch { scrutinee, .. } => collect_vars_expr(scrutinee, &mut in_set),
                    MirTerminator::Return(Some(e), _) => collect_vars_expr(e, &mut in_set),
                    _ => {}
                }
                for ins in bb.instrs.iter().rev() {
                    match ins {
                        MirInstr::Assign { dst, expr, .. } | MirInstr::GhostAssign { dst, expr, .. } => {
                            in_set.remove(dst);
                            collect_vars_expr(expr, &mut in_set);
                        }
                        MirInstr::FieldAssign { obj, val, .. } => {
                            collect_vars_expr(obj, &mut in_set);
                            collect_vars_expr(val, &mut in_set);
                        }
                        MirInstr::CheckRequires { cond, .. }
                        | MirInstr::CheckEnsures { cond, .. }
                        | MirInstr::CheckInvariant { cond, .. }
                        | MirInstr::Assert { cond, .. } => collect_vars_expr(cond, &mut in_set),
                        MirInstr::CheckDecreases { expr, .. } | MirInstr::Eval { expr, .. } => {
                            collect_vars_expr(expr, &mut in_set);
                        }
                        MirInstr::DivCheck { lhs, rhs, .. } => {
                            collect_vars_expr(lhs, &mut in_set);
                            collect_vars_expr(rhs, &mut in_set);
                        }
                        MirInstr::IndexCheck { list, index, .. } => {
                            collect_vars_expr(list, &mut in_set);
                            collect_vars_expr(index, &mut in_set);
                        }
                        MirInstr::CallSite { args, .. } | MirInstr::UseLemma { args, .. } => {
                            for a in args { collect_vars_expr(a, &mut in_set); }
                        }
                        MirInstr::Drop { var, .. } => {
                            in_set.insert(var.clone());
                        }
                    }
                }
                if live_out.get(&bb.id) != Some(&out_set) || live_in.get(&bb.id) != Some(&in_set) {
                    live_out.insert(bb.id, out_set);
                    live_in.insert(bb.id, in_set);
                    changed = true;
                }
            }
        }
        live_in
    }
}

fn successors(term: &MirTerminator) -> Vec<usize> {
    match term {
        MirTerminator::Goto(b) => vec![*b],
        MirTerminator::Branch { then_bb, else_bb, .. } => vec![*then_bb, *else_bb],
        MirTerminator::Switch { targets, default_bb, .. } => {
            let mut v: Vec<usize> = targets.iter().map(|(_, b)| *b).collect();
            if let Some(d) = default_bb { v.push(*d); }
            v
        }
        MirTerminator::Return(_, _) => vec![],
    }
}

fn collect_vars_expr(expr: &Expr, out: &mut HashSet<String>) {
    match &expr.node {
        ExprNode::Identifier(n) => { out.insert(n.clone()); }
        ExprNode::Binary(l, _, r) | ExprNode::Comparison(l, _, r) | ExprNode::Logical(l, _, r) => {
            collect_vars_expr(l, out);
            collect_vars_expr(r, out);
        }
        ExprNode::Call(_, args) | ExprNode::EnumCreate(_, _, args) | ExprNode::ListLiteral(args) => {
            for a in args { collect_vars_expr(a, out); }
        }
        ExprNode::MethodCall(o, _, args) => {
            collect_vars_expr(o, out);
            for a in args { collect_vars_expr(a, out); }
        }
        ExprNode::StructCreate(_, fs) => {
            for (_, v) in fs { collect_vars_expr(v, out); }
        }
        ExprNode::MapLiteral(es) => {
            for (k, v) in es {
                collect_vars_expr(k, out);
                collect_vars_expr(v, out);
            }
        }
        ExprNode::FieldAccess(o, _)
        | ExprNode::UnaryNot(o)
        | ExprNode::UnaryNeg(o)
        | ExprNode::Borrow(o)
        | ExprNode::MutBorrow(o)
        | ExprNode::Receive(o)
        | ExprNode::TryExpr(o)
        | ExprNode::Await(o)
        | ExprNode::Old(o) => collect_vars_expr(o, out),
        _ => {}
    }
}

struct CfgBuilder {
    blocks: Vec<MirBlock>,
    cur_bb: usize,
    callees: BTreeSet<String>,
    loop_stack: Vec<(usize, usize)>, // (continue_bb, break_bb)
}

impl CfgBuilder {
    fn new() -> Self {
        let entry = MirBlock {
            id: 0,
            label: "entry".to_string(),
            instrs: Vec::new(),
            terminator: MirTerminator::Return(None, Span::default()),
        };
        Self {
            blocks: vec![entry],
            cur_bb: 0,
            callees: BTreeSet::new(),
            loop_stack: Vec::new(),
        }
    }

    fn new_block(&mut self, label: impl Into<String>) -> usize {
        let id = self.blocks.len();
        self.blocks.push(MirBlock {
            id,
            label: label.into(),
            instrs: Vec::new(),
            terminator: MirTerminator::Return(None, Span::default()),
        });
        id
    }

    fn push(&mut self, instr: MirInstr) {
        self.blocks[self.cur_bb].instrs.push(instr);
    }

    fn set_term(&mut self, term: MirTerminator) {
        self.blocks[self.cur_bb].terminator = term;
    }

    fn emit_expr_checks(&mut self, expr: &Expr) {
        match &expr.node {
            ExprNode::Binary(l, op, r) => {
                self.emit_expr_checks(l);
                self.emit_expr_checks(r);
                if matches!(op, Op::Div | Op::Mod) {
                    self.push(MirInstr::DivCheck {
                        lhs: (**l).clone(),
                        rhs: (**r).clone(),
                        is_mod: matches!(op, Op::Mod),
                        span: expr.span,
                    });
                }
            }
            ExprNode::Comparison(l, _, r) | ExprNode::Logical(l, _, r) => {
                self.emit_expr_checks(l);
                self.emit_expr_checks(r);
            }
            ExprNode::Call(name, args) => {
                for a in args {
                    self.emit_expr_checks(a);
                }
                self.callees.insert(name.clone());
                if (name == "get_list" || name == "set_list") && args.len() >= 2 {
                    self.push(MirInstr::IndexCheck {
                        list: args[0].clone(),
                        index: args[1].clone(),
                        span: expr.span,
                    });
                }
                self.push(MirInstr::CallSite {
                    callee: name.clone(),
                    args: args.clone(),
                    span: expr.span,
                });
            }
            ExprNode::MethodCall(obj, mname, args) => {
                self.emit_expr_checks(obj);
                for a in args {
                    self.emit_expr_checks(a);
                }
                self.callees.insert(mname.clone());
                self.push(MirInstr::CallSite {
                    callee: mname.clone(),
                    args: args.clone(),
                    span: expr.span,
                });
            }
            ExprNode::UnaryNot(i)
            | ExprNode::UnaryNeg(i)
            | ExprNode::Borrow(i)
            | ExprNode::MutBorrow(i)
            | ExprNode::Receive(i)
            | ExprNode::FieldAccess(i, _)
            | ExprNode::TryExpr(i)
            | ExprNode::Await(i)
            | ExprNode::Old(i) => self.emit_expr_checks(i),
            ExprNode::StructCreate(_, fs) => {
                for (_, v) in fs { self.emit_expr_checks(v); }
            }
            ExprNode::EnumCreate(_, _, args) | ExprNode::ListLiteral(args) => {
                for a in args { self.emit_expr_checks(a); }
            }
            ExprNode::MapLiteral(es) => {
                for (k, v) in es {
                    self.emit_expr_checks(k);
                    self.emit_expr_checks(v);
                }
            }
            _ => {}
        }
    }

    fn lower_stmts(&mut self, stmts: &[Stmt], ensures: &[(Expr, Span)]) {
        for stmt in stmts {
            match &stmt.node {
                StmtNode::Requires(c) => {
                    self.push(MirInstr::CheckRequires { cond: c.clone(), span: stmt.span });
                }
                StmtNode::Ensures(_) => {
                    // Checked at every return point (hoisted into function header)
                }
                StmtNode::Invariant(c) => {
                    self.push(MirInstr::CheckInvariant { cond: c.clone(), span: stmt.span });
                }
                StmtNode::Decreases(e) => {
                    self.push(MirInstr::CheckDecreases { expr: e.clone(), span: stmt.span });
                }
                StmtNode::Assert(c) => {
                    self.push(MirInstr::Assert { cond: c.clone(), span: stmt.span });
                }
                StmtNode::GhostSet(dst, expr, _) => {
                    self.push(MirInstr::GhostAssign { dst: dst.clone(), expr: expr.clone(), span: stmt.span });
                }
                StmtNode::UseLemma(lemma, args) => {
                    self.callees.insert(lemma.clone());
                    self.push(MirInstr::UseLemma { lemma: lemma.clone(), args: args.clone(), span: stmt.span });
                }
                StmtNode::Set(dst, expr, _) => {
                    self.emit_expr_checks(expr);
                    self.push(MirInstr::Assign { dst: dst.clone(), expr: expr.clone(), span: stmt.span });
                }
                StmtNode::FieldSet(obj, field, val) => {
                    self.emit_expr_checks(obj);
                    self.emit_expr_checks(val);
                    self.push(MirInstr::FieldAssign {
                        obj: (**obj).clone(),
                        field: field.clone(),
                        val: val.clone(),
                        span: stmt.span,
                    });
                }
                StmtNode::Display(e) | StmtNode::ExprStmt(e) | StmtNode::MatchGuard(e) => {
                    self.emit_expr_checks(e);
                    self.push(MirInstr::Eval { expr: e.clone(), span: stmt.span });
                }
                StmtNode::Send(v, c) => {
                    self.emit_expr_checks(v);
                    self.emit_expr_checks(c);
                }
                StmtNode::Spawn(f, args) => {
                    for a in args { self.emit_expr_checks(a); }
                    self.callees.insert(f.clone());
                    self.push(MirInstr::CallSite { callee: f.clone(), args: args.clone(), span: stmt.span });
                }
                StmtNode::Return(e) => {
                    self.emit_expr_checks(e);
                    for (ens, esp) in ensures {
                        self.push(MirInstr::CheckEnsures { cond: ens.clone(), span: *esp });
                    }
                    self.set_term(MirTerminator::Return(Some(e.clone()), stmt.span));
                    let dead = self.new_block("after_return");
                    self.cur_bb = dead;
                }
                StmtNode::If(cond, tb, eb) => {
                    self.emit_expr_checks(cond);
                    let then_bb = self.new_block("if_then");
                    let else_bb = self.new_block("if_else");
                    let merge_bb = self.new_block("if_merge");
                    self.set_term(MirTerminator::Branch {
                        cond: cond.clone(),
                        then_bb,
                        else_bb,
                        span: stmt.span,
                    });
                    self.cur_bb = then_bb;
                    self.lower_stmts(tb, ensures);
                    self.set_term(MirTerminator::Goto(merge_bb));
                    self.cur_bb = else_bb;
                    if let Some(eb_stmts) = eb {
                        self.lower_stmts(eb_stmts, ensures);
                    }
                    self.set_term(MirTerminator::Goto(merge_bb));
                    self.cur_bb = merge_bb;
                }
                StmtNode::RepeatWhile(cond, body) => {
                    let hdr_bb = self.new_block("while_hdr");
                    let body_bb = self.new_block("while_body");
                    let exit_bb = self.new_block("while_exit");
                    self.set_term(MirTerminator::Goto(hdr_bb));
                    self.cur_bb = hdr_bb;
                    self.emit_expr_checks(cond);
                    self.set_term(MirTerminator::Branch {
                        cond: cond.clone(),
                        then_bb: body_bb,
                        else_bb: exit_bb,
                        span: stmt.span,
                    });
                    self.loop_stack.push((hdr_bb, exit_bb));
                    self.cur_bb = body_bb;
                    self.lower_stmts(body, ensures);
                    self.set_term(MirTerminator::Goto(hdr_bb));
                    self.loop_stack.pop();
                    self.cur_bb = exit_bb;
                }
                StmtNode::ForEach(_, iter_expr, body) => {
                    self.emit_expr_checks(iter_expr);
                    let hdr_bb = self.new_block("foreach_hdr");
                    let body_bb = self.new_block("foreach_body");
                    let exit_bb = self.new_block("foreach_exit");
                    self.set_term(MirTerminator::Goto(hdr_bb));
                    self.cur_bb = hdr_bb;
                    self.set_term(MirTerminator::Branch {
                        cond: iter_expr.clone(),
                        then_bb: body_bb,
                        else_bb: exit_bb,
                        span: stmt.span,
                    });
                    self.loop_stack.push((hdr_bb, exit_bb));
                    self.cur_bb = body_bb;
                    self.lower_stmts(body, ensures);
                    self.set_term(MirTerminator::Goto(hdr_bb));
                    self.loop_stack.pop();
                    self.cur_bb = exit_bb;
                }
                StmtNode::Break => {
                    if let Some(&(_, break_bb)) = self.loop_stack.last() {
                        self.set_term(MirTerminator::Goto(break_bb));
                        let dead = self.new_block("after_break");
                        self.cur_bb = dead;
                    }
                }
                StmtNode::Continue => {
                    if let Some(&(cont_bb, _)) = self.loop_stack.last() {
                        self.set_term(MirTerminator::Goto(cont_bb));
                        let dead = self.new_block("after_continue");
                        self.cur_bb = dead;
                    }
                }
                StmtNode::Match(scrut, arms) => {
                    self.emit_expr_checks(scrut);
                    let merge_bb = self.new_block("match_merge");
                    let mut targets = Vec::new();
                    let mut default_bb = None;
                    let origin = self.cur_bb;
                    for (pat, _, arm_body) in arms {
                        let arm_bb = self.new_block(format!("arm_{}", pat));
                        if pat == "_" {
                            default_bb = Some(arm_bb);
                        } else {
                            targets.push((pat.clone(), arm_bb));
                        }
                        self.cur_bb = arm_bb;
                        self.lower_stmts(arm_body, ensures);
                        self.set_term(MirTerminator::Goto(merge_bb));
                    }
                    self.blocks[origin].terminator = MirTerminator::Switch {
                        scrutinee: scrut.clone(),
                        targets,
                        default_bb: default_bb.or(Some(merge_bb)),
                    };
                    self.cur_bb = merge_bb;
                }
            }
        }
    }
}

fn lower_function(func: &Function) -> MirFunction {
    let mut requires = Vec::new();
    let mut ensures = Vec::new();
    let mut decreases = None;
    for s in &func.body {
        match &s.node {
            StmtNode::Requires(e) => requires.push((e.clone(), s.span)),
            StmtNode::Ensures(e) => ensures.push((e.clone(), s.span)),
            StmtNode::Decreases(e) if decreases.is_none() => decreases = Some((e.clone(), s.span)),
            _ => {}
        }
    }
    let mut b = CfgBuilder::new();
    b.lower_stmts(&func.body, &ensures);
    MirFunction {
        name: func.name.clone(),
        params: func.params.clone(),
        return_type: func.return_type.clone(),
        is_total: func.is_total,
        is_ghost: func.is_ghost,
        is_nogc: func.is_nogc,
        requires,
        ensures,
        decreases,
        blocks: b.blocks,
        direct_callees: b.callees,
    }
}

fn lower_method(md: &MethodDef) -> MirFunction {
    let mut params = vec![("self".to_string(), false, Some(TypeAnnotation::UserDefined(md.struct_name.clone())))];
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
        doc_comment: md.doc_comment.clone(),
    };
    lower_function(&synth)
}

pub fn fmt_expr(expr: &Expr) -> String {
    match &expr.node {
        ExprNode::Integer(n) => n.to_string(),
        ExprNode::FloatLiteral(f) => format!("{}", f),
        ExprNode::BoolLiteral(b) => b.to_string(),
        ExprNode::StringLiteral(s) => format!("{:?}", s),
        ExprNode::Identifier(n) => n.clone(),
        ExprNode::Binary(l, op, r) => {
            let s = match op { Op::Add => "+", Op::Sub => "-", Op::Mul => "*", Op::Div => "/", Op::Mod => "%" };
            format!("({} {} {})", fmt_expr(l), s, fmt_expr(r))
        }
        ExprNode::Comparison(l, op, r) => {
            let s = match op {
                CompOp::LessThan => "<",
                CompOp::GreaterThan => ">",
                CompOp::LessEqual => "<=",
                CompOp::GreaterEqual => ">=",
                CompOp::Equals => "==",
                CompOp::NotEquals => "!=",
            };
            format!("({} {} {})", fmt_expr(l), s, fmt_expr(r))
        }
        ExprNode::Logical(l, op, r) => {
            let s = match op { LogicalOp::And => "&&", LogicalOp::Or => "||" };
            format!("({} {} {})", fmt_expr(l), s, fmt_expr(r))
        }
        ExprNode::Call(f, args) => {
            let a: Vec<String> = args.iter().map(fmt_expr).collect();
            format!("{}({})", f, a.join(", "))
        }
        ExprNode::MethodCall(o, m, args) => {
            let a: Vec<String> = args.iter().map(fmt_expr).collect();
            format!("{}.{}({})", fmt_expr(o), m, a.join(", "))
        }
        ExprNode::FieldAccess(o, f) => format!("{}.{}", fmt_expr(o), f),
        ExprNode::UnaryNot(i) => format!("!({})", fmt_expr(i)),
        ExprNode::UnaryNeg(i) => format!("-({})", fmt_expr(i)),
        ExprNode::Borrow(i) => format!("borrow {}", fmt_expr(i)),
        ExprNode::MutBorrow(i) => format!("mut borrow {}", fmt_expr(i)),
        ExprNode::Receive(i) => format!("recv({})", fmt_expr(i)),
        ExprNode::Await(i) => format!("await({})", fmt_expr(i)),
        ExprNode::TryExpr(i) => format!("try({})", fmt_expr(i)),
        ExprNode::Old(i) => format!("old({})", fmt_expr(i)),
        ExprNode::Hole(Some(h)) => format!("todo({:?})", h),
        ExprNode::Hole(None) => "?".to_string(),
        ExprNode::ForAll { var, domain, body } => match domain {
            crate::ast::QuantDomain::Range(lo, hi) => {
                format!("forall {} in {}..{}: {}", var, fmt_expr(lo), fmt_expr(hi), fmt_expr(body))
            }
            crate::ast::QuantDomain::List(xs) => {
                format!("forall {} in {}: {}", var, fmt_expr(xs), fmt_expr(body))
            }
        },
        ExprNode::Exists { var, domain, body } => match domain {
            crate::ast::QuantDomain::Range(lo, hi) => {
                format!("exists {} in {}..{}: {}", var, fmt_expr(lo), fmt_expr(hi), fmt_expr(body))
            }
            crate::ast::QuantDomain::List(xs) => {
                format!("exists {} in {}: {}", var, fmt_expr(xs), fmt_expr(body))
            }
        },
        ExprNode::Channel => "channel".to_string(),
        ExprNode::ListLiteral(xs) => {
            let a: Vec<String> = xs.iter().map(fmt_expr).collect();
            format!("[{}]", a.join(", "))
        }
        ExprNode::MapLiteral(es) => {
            let a: Vec<String> = es.iter().map(|(k, v)| format!("{}: {}", fmt_expr(k), fmt_expr(v))).collect();
            format!("{{{}}}", a.join(", "))
        }
        ExprNode::StructCreate(n, fs) => {
            let a: Vec<String> = fs.iter().map(|(k, v)| format!("{}: {}", k, fmt_expr(v))).collect();
            format!("{} {{{}}}", n, a.join(", "))
        }
        ExprNode::EnumCreate(e, v, args) => {
            let a: Vec<String> = args.iter().map(fmt_expr).collect();
            if e.is_empty() { format!("{}({})", v, a.join(", ")) } else { format!("{}::{}({})", e, v, a.join(", ")) }
        }
        ExprNode::Closure(ps, _) => format!("|{}| {{ ... }}", ps.join(", ")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lexer::Lexer;
    use crate::parser::Parser;

    #[test]
    fn test_mir_lowering_contracts_and_liveness() {
        let src = r#"Total to sum_list with xs as List of Int returning Int:
    It requires that length_list(xs) >= 1.
    It guarantees that the result >= 0.
    Set acc to 0.
    Set i to 0.
    While i < length_list(xs):
        Maintaining i >= 0.
        Decreasing length_list(xs) - i.
        Set v to get_list(xs and i).
        If v > 0:
            Set acc to acc + v.
        Set i to i + 1.
    Return acc.
"#;
        let mut lexer = Lexer::new(src);
        let tokens = lexer.tokenize().expect("lex");
        let mut parser = Parser::new(tokens);
        let program = parser.parse_program().expect("parse");

        let mir = MirModule::lower_program(&program);
        assert_eq!(mir.functions.len(), 1);
        let f = &mir.functions[0];
        assert!(f.is_total);
        assert_eq!(f.requires.len(), 1);
        assert_eq!(f.ensures.len(), 1);
        assert!(f.blocks.len() >= 4);

        let text = mir.dump();
        assert!(text.contains("total fn sum_list"));
        assert!(text.contains("@requires"));
        assert!(text.contains("@ensures"));
        assert!(text.contains("check_bounds(xs, i)"));
        assert!(text.contains("check_decreases"));

        let live = f.live_in_per_block();
        assert!(live.get(&0).map(|s| s.contains("xs")).unwrap_or(false));
    }
}
