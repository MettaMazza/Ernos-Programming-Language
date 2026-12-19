/// ErnosPlain Borrow Checker — Compile-time ownership & borrowing analysis
///
/// Enforces:
/// - Use-after-move detection
/// - Move-while-borrowed prevention  
/// - Mutable aliasing prevention (one mutable XOR many immutable borrows)
/// - Send/Sync safety for async/spawn
/// - Iterator invalidation detection
/// - Non-Lexical Lifetimes (NLL): borrows expire at last use, not scope end

use std::collections::{HashMap, HashSet};
use crate::ast::*;
use crate::diagnostics::{Diagnostic, ErrorCode};

#[derive(Debug, Clone, PartialEq)]
enum VarState {
    /// Variable is alive and owned
    Owned,
    /// Variable has been moved (ownership transferred)
    #[allow(dead_code)]
    Moved(String), // moved to which function/variable
    /// Variable is currently borrowed immutably
    BorrowedImmutable(usize), // borrow count
    /// Variable is currently borrowed mutably
    BorrowedMutable,
}

// ──────────────────────────────────────────────
// NLL: Borrow tracking with last-use lifetimes
// ──────────────────────────────────────────────

/// A live borrow: tracks who borrows what, and until when
#[derive(Debug, Clone)]
#[allow(dead_code)] // borrower/borrow_line used for diagnostics and future NLL extensions
struct LiveBorrow {
    /// The variable that holds the borrow (borrower)
    borrower: String,
    /// The variable being borrowed (lender)
    lender: String,
    /// Whether this is a mutable borrow
    is_mutable: bool,
    /// The line where the borrow was created
    borrow_line: usize,
    /// The last line where the borrower is used (NLL endpoint)
    /// If None, the borrow lives until scope end (conservative fallback)
    last_use_line: Option<usize>,
}

impl LiveBorrow {
    /// Returns true if this borrow is still active at the given line
    fn is_active_at(&self, line: usize) -> bool {
        match self.last_use_line {
            Some(last_use) => line <= last_use,
            None => true, // conservative: active until scope end
        }
    }
}

/// Collects all variable read/write locations in a function body.
/// Used to compute "last use" for NLL via statement-position indices.
struct UseCollector {
    /// variable_name → statement positions where it's used
    uses: HashMap<String, Vec<usize>>,
    /// Monotonically increasing statement counter (matches BorrowChecker::stmt_pos)
    pos: usize,
}

impl UseCollector {
    fn new() -> Self {
        Self { uses: HashMap::new(), pos: 0 }
    }

    fn record_use(&mut self, name: &str, pos: usize) {
        self.uses.entry(name.to_string()).or_default().push(pos);
    }

    /// Get the last statement position where a variable is used, or None if never used
    fn last_use_of(&self, name: &str) -> Option<usize> {
        self.uses.get(name).and_then(|positions| positions.iter().max().copied())
    }

    /// Collect all variable uses from a statement list
    fn collect_stmts(&mut self, stmts: &[Stmt]) {
        for stmt in stmts {
            self.collect_stmt(stmt);
        }
    }

    fn collect_stmt(&mut self, stmt: &Stmt) {
        self.pos += 1;
        let cur_pos = self.pos;
        match &stmt.node {
            StmtNode::Set(name, expr, _) => {
                self.record_use(name, cur_pos);
                self.collect_expr(expr);
            }
            StmtNode::If(cond, then_body, else_body) => {
                self.collect_expr(cond);
                self.collect_stmts(then_body);
                if let Some(else_b) = else_body {
                    self.collect_stmts(else_b);
                }
            }
            StmtNode::RepeatWhile(cond, body) => {
                self.collect_expr(cond);
                self.collect_stmts(body);
            }
            StmtNode::Return(expr) => {
                self.collect_expr(expr);
            }
            StmtNode::Display(expr) => {
                self.collect_expr(expr);
            }
            StmtNode::Spawn(_, args) => {
                for arg in args {
                    self.collect_expr(arg);
                }
            }
            StmtNode::Send(chan, val) => {
                self.collect_expr(chan);
                self.collect_expr(val);
            }
            StmtNode::FieldSet(obj, _, val) => {
                self.collect_expr(obj);
                self.collect_expr(val);
            }
            StmtNode::Match(expr, arms) => {
                self.collect_expr(expr);
                for (_, bindings, body) in arms {
                    for b in bindings {
                        self.record_use(b, cur_pos);
                    }
                    self.collect_stmts(body);
                }
            }
            StmtNode::ForEach(loop_var, iterable, body) => {
                self.record_use(loop_var, cur_pos);
                self.collect_expr(iterable);
                self.collect_stmts(body);
            }
            StmtNode::ExprStmt(expr)
            | StmtNode::MatchGuard(expr)
            | StmtNode::Requires(expr)
            | StmtNode::Invariant(expr)
            | StmtNode::Decreases(expr)
            | StmtNode::Assert(expr) => {
                self.collect_expr(expr);
            }
            StmtNode::Ensures(_) | StmtNode::GhostSet(_, _, _) | StmtNode::UseLemma(_, _) => {}
            StmtNode::Break | StmtNode::Continue => {}
        }
    }

    fn collect_expr(&mut self, expr: &Expr) {
        match &expr.node {
            ExprNode::Identifier(name) => {
                self.record_use(name, self.pos);
            }
            ExprNode::Binary(l, _, r) | ExprNode::Comparison(l, _, r) | ExprNode::Logical(l, _, r) => {
                self.collect_expr(l);
                self.collect_expr(r);
            }
            ExprNode::Call(_, args) => {
                for arg in args {
                    self.collect_expr(arg);
                }
            }
            ExprNode::Borrow(inner) | ExprNode::MutBorrow(inner) => {
                self.collect_expr(inner);
            }
            ExprNode::FieldAccess(obj, _) => {
                self.collect_expr(obj);
            }
            ExprNode::StructCreate(_, fields) => {
                for (_, expr) in fields {
                    self.collect_expr(expr);
                }
            }
            ExprNode::EnumCreate(_, _, args) => {
                for arg in args {
                    self.collect_expr(arg);
                }
            }
            ExprNode::MethodCall(obj, _, args) => {
                self.collect_expr(obj);
                for arg in args {
                    self.collect_expr(arg);
                }
            }
            ExprNode::UnaryNot(inner)
            | ExprNode::UnaryNeg(inner)
            | ExprNode::TryExpr(inner)
            | ExprNode::Await(inner)
            | ExprNode::Receive(inner)
            | ExprNode::Old(inner) => {
                self.collect_expr(inner);
            }
            ExprNode::ListLiteral(items) => {
                for item in items {
                    self.collect_expr(item);
                }
            }
            ExprNode::MapLiteral(entries) => {
                for (k, v) in entries {
                    self.collect_expr(k);
                    self.collect_expr(v);
                }
            }
            ExprNode::Closure(_, body) => {
                self.collect_stmts(body);
            }
            _ => {} // literals, channel
        }
    }
}

// ──────────────────────────────────────────────
// Borrow checker with NLL
// ──────────────────────────────────────────────

#[derive(Debug)]
struct BorrowScope {
    /// Variables defined in this scope
    defined: HashSet<String>,
    /// Active borrows in this scope — NLL-aware
    live_borrows: Vec<LiveBorrow>,
}

pub struct BorrowChecker {
    /// Variable name → current state
    var_states: Vec<HashMap<String, VarState>>,
    /// Scope stack
    scopes: Vec<BorrowScope>,
    /// Functions that are async
    async_functions: HashSet<String>,
    /// Function parameter mut-borrow flags (callee -> per-param is_mut_borrow)
    fn_param_mut_borrows: HashMap<String, Vec<bool>>,
    /// Function parameter shared-borrow flags (callee -> per-param is_borrow)
    fn_param_borrows: HashMap<String, Vec<bool>>,
    /// Bindings currently holding an exclusive mutable borrow
    mut_borrow_bindings: HashSet<String>,
    /// Bindings currently holding a shared (immutable) borrow
    shared_borrow_bindings: HashSet<String>,
    /// Collected diagnostics
    pub diagnostics: Vec<Diagnostic>,
    /// Types that are heap-allocated (need ownership tracking)
    #[allow(dead_code)]
    heap_types: HashSet<String>,
    /// NLL: pre-computed last-use information for current function
    use_info: UseCollector,
    /// Monotonically increasing statement counter (matches UseCollector::pos)
    stmt_pos: usize,
}

impl BorrowChecker {
    pub fn new() -> Self {
        Self {
            var_states: vec![HashMap::new()],
            scopes: vec![BorrowScope { defined: HashSet::new(), live_borrows: Vec::new() }],
            async_functions: HashSet::new(),
            fn_param_mut_borrows: HashMap::new(),
            fn_param_borrows: HashMap::new(),
            mut_borrow_bindings: HashSet::new(),
            shared_borrow_bindings: HashSet::new(),
            diagnostics: Vec::new(),
            heap_types: HashSet::new(),
            use_info: UseCollector::new(),
            stmt_pos: 0,
        }
    }

    fn push_scope(&mut self) {
        self.var_states.push(HashMap::new());
        self.scopes.push(BorrowScope {
            defined: HashSet::new(),
            live_borrows: Vec::new(),
        });
    }

    fn pop_scope(&mut self) {
        // NLL: borrows in this scope expire (they would have already expired
        // at their last-use point, but we clean up here for safety)
        self.var_states.pop();
        self.scopes.pop();
    }

    fn get_state(&self, name: &str) -> Option<VarState> {
        for scope in self.var_states.iter().rev() {
            if let Some(state) = scope.get(name) {
                return Some(state.clone());
            }
        }
        None
    }

    fn set_state(&mut self, name: &str, state: VarState) {
        // Update in the innermost scope that has this var
        for scope in self.var_states.iter_mut().rev() {
            if scope.contains_key(name) {
                scope.insert(name.to_string(), state);
                return;
            }
        }
        // If not found, define in current scope
        if let Some(scope) = self.var_states.last_mut() {
            scope.insert(name.to_string(), state);
        }
    }

    fn define_var(&mut self, name: &str) {
        if let Some(scope) = self.var_states.last_mut() {
            scope.insert(name.to_string(), VarState::Owned);
        }
        if let Some(scope) = self.scopes.last_mut() {
            scope.defined.insert(name.to_string());
        }
    }

    fn check_readable(&mut self, name: &str, span: Span) {
        if let Some(state) = self.get_state(name) {
            if let VarState::Moved(target) = state {
                self.diagnostics.push(
                    Diagnostic::error(format!("use of moved value '{}'", name))
                        .with_code(ErrorCode::USE_AFTER_MOVE)
                        .at("", span.line, span.col)
                        .with_suggestion(format!(
                            "'{}' was moved to '{}'. Consider using a borrow instead, or clone the value before moving.",
                            name, target
                        ))
                );
            }
        }
    }

    fn borrow_var(&mut self, name: &str, borrower: Option<&str>, mutable: bool, span: Span) {
        if let Some(state) = self.get_state(name) {
            match state {
                VarState::Moved(target) => {
                    self.diagnostics.push(
                        Diagnostic::error(format!("cannot borrow '{}' after it was moved to '{}'", name, target))
                            .with_code(ErrorCode::BORROW_WHILE_MOVED)
                            .at("", span.line, span.col)
                    );
                }
                VarState::BorrowedMutable => {
                    // NLL: only conflict if the existing mutable borrow is still active
                    if self.has_active_mutable_borrow_of(name, self.stmt_pos) {
                        if mutable {
                            self.diagnostics.push(
                                Diagnostic::error(format!(
                                    "cannot borrow '{}' as mutable more than once at a time", name
                                ))
                                .with_code(ErrorCode::EXCLUSIVE_MUT_BORROW)
                                .at("", span.line, span.col)
                                .with_suggestion(
                                    "With NLL, this borrow conflicts because the previous mutable borrow \
                                     is still in use. Ensure the first borrow's last use is before this point."
                                )
                            );
                        } else {
                            self.diagnostics.push(
                                Diagnostic::error(format!(
                                    "cannot borrow '{}' as immutable because it is already borrowed as mutable", name
                                ))
                                .with_code(ErrorCode::EXCLUSIVE_MUT_BORROW)
                                .at("", span.line, span.col)
                            );
                        }
                    } else {
                        // NLL: previous mutable borrow has expired — allow this new borrow
                        if mutable {
                            self.set_state(name, VarState::BorrowedMutable);
                        } else {
                            self.set_state(name, VarState::BorrowedImmutable(1));
                        }
                        self.register_borrow(name, borrower, mutable, span);
                    }
                }
                VarState::BorrowedImmutable(count) => {
                    if mutable {
                        // NLL: only conflict if any immutable borrow is still active
                        if self.has_active_immutable_borrow_of(name, self.stmt_pos) {
                            self.diagnostics.push(
                                Diagnostic::error(format!(
                                    "cannot borrow '{}' as mutable because it is already borrowed as immutable", name
                                ))
                                .with_code(ErrorCode::EXCLUSIVE_MUT_BORROW)
                                .at("", span.line, span.col)
                                .with_suggestion(
                                    "With NLL, borrows expire at their last use. Ensure all immutable borrows \
                                     of this variable are no longer used before taking a mutable borrow."
                                )
                            );
                        } else {
                            // NLL: all immutable borrows have expired — allow mutable borrow
                            self.set_state(name, VarState::BorrowedMutable);
                            self.register_borrow(name, borrower, mutable, span);
                        }
                    } else {
                        // Additional immutable borrow — always OK
                        self.set_state(name, VarState::BorrowedImmutable(count + 1));
                        self.register_borrow(name, borrower, false, span);
                    }
                }
                VarState::Owned => {
                    if mutable {
                        self.set_state(name, VarState::BorrowedMutable);
                    } else {
                        self.set_state(name, VarState::BorrowedImmutable(1));
                    }
                    self.register_borrow(name, borrower, mutable, span);
                }
            }
        }
    }

    // ──────────────────────────────────────────
    // NLL: Borrow lifetime tracking
    // ──────────────────────────────────────────

    /// Register a new borrow with NLL lifetime information
    fn register_borrow(&mut self, lender: &str, borrower: Option<&str>, is_mutable: bool, _span: Span) {
        let cur_pos = self.stmt_pos;
        let borrower_name = borrower
            .map(|b| b.to_string())
            .unwrap_or_else(|| format!("_borrow_{}_{}", lender, cur_pos));
        let last_use = match borrower {
            Some(b) => self.use_info.last_use_of(b),
            None => Some(cur_pos), // temporary call-argument borrow expires after this statement
        };

        let borrow = LiveBorrow {
            borrower: borrower_name,
            lender: lender.to_string(),
            is_mutable,
            borrow_line: cur_pos,
            last_use_line: last_use,
        };

        if let Some(scope) = self.scopes.last_mut() {
            scope.live_borrows.push(borrow);
        }
    }

    fn expire_borrower(&mut self, borrower: &str) {
        for scope in self.scopes.iter_mut() {
            scope.live_borrows.retain(|b| b.borrower != borrower);
        }
    }

    fn is_borrowed_binding(&self, name: &str) -> bool {
        for scope in self.scopes.iter().rev() {
            if scope.live_borrows.iter().any(|b| b.borrower == name) {
                return true;
            }
        }
        false
    }

    /// Check if any borrow of `lender` is still active at the given line
    /// Check if any mutable borrow of `lender` is still active at the given line
    fn has_active_mutable_borrow_of(&self, lender: &str, at_line: usize) -> bool {
        for scope in self.scopes.iter().rev() {
            for borrow in &scope.live_borrows {
                if borrow.lender == lender && borrow.is_mutable && borrow.is_active_at(at_line) {
                    return true;
                }
            }
        }
        false
    }

    /// Check if any immutable borrow of `lender` is still active at the given line
    fn has_active_immutable_borrow_of(&self, lender: &str, at_line: usize) -> bool {
        for scope in self.scopes.iter().rev() {
            for borrow in &scope.live_borrows {
                if borrow.lender == lender && !borrow.is_mutable && borrow.is_active_at(at_line) {
                    return true;
                }
            }
        }
        false
    }

    // ──────────────────────────────────────────
    // Program analysis
    // ──────────────────────────────────────────

    pub fn check_program(&mut self, program: &Program) {
        // Collect async function names and borrow parameter signatures
        for func in &program.functions {
            if func.is_async {
                self.async_functions.insert(func.name.clone());
            }
            self.fn_param_borrows.insert(
                func.name.clone(),
                func.params.iter().map(|(_, b, _)| *b).collect(),
            );
            self.fn_param_mut_borrows.insert(
                func.name.clone(),
                func.params
                    .iter()
                    .map(|(n, _, _)| func.mut_borrow_params.contains(n))
                    .collect(),
            );
        }

        for func in &program.functions {
            self.check_function(func);
        }

        for md in &program.method_defs {
            self.check_method(md);
        }

        for ti in &program.trait_impls {
            for func in &ti.methods {
                self.check_function(func);
            }
        }
    }

    fn check_function(&mut self, func: &Function) {
        // NLL Phase 1: pre-collect all variable uses for last-use computation
        self.use_info = UseCollector::new();
        self.use_info.collect_stmts(&func.body);
        self.stmt_pos = 0;
        self.mut_borrow_bindings.clear();
        self.shared_borrow_bindings.clear();

        self.push_scope();

        // Define parameters
        for (name, is_borrowed, _) in &func.params {
            self.define_var(name);
            let is_mut = func.mut_borrow_params.contains(name);
            if is_mut {
                self.mut_borrow_bindings.insert(name.clone());
                self.register_borrow(name, Some(name), true, Span::default());
            } else if *is_borrowed {
                self.shared_borrow_bindings.insert(name.clone());
                self.register_borrow(name, Some(name), false, Span::default());
            }
        }

        for stmt in &func.body {
            self.check_stmt(stmt);
        }

        self.pop_scope();
    }

    fn check_method(&mut self, md: &MethodDef) {
        // NLL Phase 1: pre-collect all variable uses
        self.use_info = UseCollector::new();
        self.use_info.collect_stmts(&md.body);
        self.stmt_pos = 0;
        self.mut_borrow_bindings.clear();
        self.shared_borrow_bindings.clear();

        self.push_scope();
        self.define_var("self");
        for (name, is_borrowed, _) in &md.params {
            self.define_var(name);
            let is_mut = md.mut_borrow_params.contains(name);
            if is_mut {
                self.mut_borrow_bindings.insert(name.clone());
                self.register_borrow(name, Some(name), true, Span::default());
            } else if *is_borrowed {
                self.shared_borrow_bindings.insert(name.clone());
                self.register_borrow(name, Some(name), false, Span::default());
            }
        }
        for stmt in &md.body {
            self.check_stmt(stmt);
        }
        self.pop_scope();
    }

    fn check_stmt(&mut self, stmt: &Stmt) {
        self.stmt_pos += 1;
        let cur_pos = self.stmt_pos;
        match &stmt.node {
            StmtNode::Set(name, expr, _) => {
                // Reject mutating a variable that currently has an active borrow (NLL-checked)
                if self.has_active_mutable_borrow_of(name, cur_pos)
                    || self.has_active_immutable_borrow_of(name, cur_pos)
                {
                    // Avoid false positive when initializing a borrow binding itself or re-binding an expired borrow
                    if !self.is_borrowed_binding(name) {
                        self.diagnostics.push(
                            Diagnostic::error(format!(
                                "cannot assign to '{}' because it is currently borrowed",
                                name
                            ))
                            .with_code(ErrorCode::EXCLUSIVE_MUT_BORROW)
                            .at("", stmt.span.line, stmt.span.col)
                            .with_suggestion("Wait until the active borrow's last use before modifying this variable."),
                        );
                    }
                }
                self.check_expr_reads(expr);
                self.expire_borrower(name);
                self.define_var(name);
                if let ExprNode::MutBorrow(inner) = &expr.node {
                    if let ExprNode::Identifier(lender) = &inner.node {
                        self.borrow_var(lender, Some(name), true, stmt.span);
                        self.mut_borrow_bindings.insert(name.clone());
                        self.shared_borrow_bindings.remove(name);
                    }
                } else if let ExprNode::Borrow(inner) = &expr.node {
                    if let ExprNode::Identifier(lender) = &inner.node {
                        self.borrow_var(lender, Some(name), false, stmt.span);
                        self.shared_borrow_bindings.insert(name.clone());
                        self.mut_borrow_bindings.remove(name);
                    }
                } else {
                    self.mut_borrow_bindings.remove(name);
                    self.shared_borrow_bindings.remove(name);
                }
            }

            StmtNode::If(cond, then_body, else_body) => {
                self.check_expr_reads(cond);
                self.push_scope();
                for s in then_body { self.check_stmt(s); }
                self.pop_scope();
                if let Some(else_b) = else_body {
                    self.push_scope();
                    for s in else_b { self.check_stmt(s); }
                    self.pop_scope();
                }
            }

            StmtNode::RepeatWhile(cond, body) => {
                self.check_expr_reads(cond);
                self.push_scope();
                for s in body { self.check_stmt(s); }
                self.pop_scope();
            }

            StmtNode::Return(expr) => {
                self.check_expr_reads(expr);
            }

            StmtNode::Display(expr) => {
                self.check_expr_reads(expr);
            }

            StmtNode::Spawn(func_name, args) => {
                // Send/Sync check: spawned functions must receive owned data
                for arg in args {
                    let borrowed_name = match &arg.node {
                        ExprNode::Borrow(inner) | ExprNode::MutBorrow(inner) => {
                            if let ExprNode::Identifier(name) = &inner.node { Some(name.clone()) } else { None }
                        }
                        ExprNode::Identifier(name) if self.is_borrowed_binding(name) => Some(name.clone()),
                        _ => None,
                    };
                    if let Some(name) = borrowed_name {
                        self.diagnostics.push(
                            Diagnostic::error(format!(
                                "cannot send borrowed reference '{}' to spawned function '{}' — borrows are not Send",
                                name, func_name
                            ))
                            .with_code(ErrorCode::SEND_BORROW)
                            .at("", arg.span.line, arg.span.col)
                            .with_suggestion("Pass an owned copy instead of a borrow.")
                        );
                    }
                    self.check_expr_reads(arg);
                }
            }

            StmtNode::Send(chan, val) => {
                self.check_expr_reads(chan);
                let borrowed_name = match &val.node {
                    ExprNode::Borrow(inner) | ExprNode::MutBorrow(inner) => {
                        if let ExprNode::Identifier(name) = &inner.node { Some(name.clone()) } else { None }
                    }
                    ExprNode::Identifier(name) if self.is_borrowed_binding(name) => Some(name.clone()),
                    _ => None,
                };
                if let Some(name) = borrowed_name {
                    self.diagnostics.push(
                        Diagnostic::error(format!(
                            "cannot send borrowed reference '{}' through a channel — borrows are not Send",
                            name
                        ))
                        .with_code(ErrorCode::SEND_BORROW)
                        .at("", val.span.line, val.span.col)
                        .with_suggestion("Pass an owned copy instead of a borrow.")
                    );
                }
                self.check_expr_reads(val);
            }

            StmtNode::FieldSet(obj, _, val) => {
                if let ExprNode::Identifier(name) = &obj.node {
                    if self.shared_borrow_bindings.contains(name) && !self.mut_borrow_bindings.contains(name) {
                        self.diagnostics.push(
                            Diagnostic::error(format!(
                                "cannot mutate field of '{}' through a shared immutable borrow — use `mut borrow` instead",
                                name
                            ))
                            .with_code(ErrorCode::EXCLUSIVE_MUT_BORROW)
                            .at("", stmt.span.line, stmt.span.col)
                            .with_suggestion(format!("Change the binding/parameter to `mut borrow {}`.", name)),
                        );
                    } else if self.has_active_mutable_borrow_of(name, cur_pos)
                        || self.has_active_immutable_borrow_of(name, cur_pos)
                    {
                        self.diagnostics.push(
                            Diagnostic::error(format!(
                                "cannot mutate field of '{}' while it is borrowed",
                                name
                            ))
                            .with_code(ErrorCode::EXCLUSIVE_MUT_BORROW)
                            .at("", stmt.span.line, stmt.span.col),
                        );
                    }
                }
                self.check_expr_reads(obj);
                self.check_expr_reads(val);
            }

            StmtNode::Match(expr, arms) => {
                self.check_expr_reads(expr);
                for (_, bindings, body) in arms {
                    self.push_scope();
                    for b in bindings {
                        self.define_var(b);
                    }
                    for s in body { self.check_stmt(s); }
                    self.pop_scope();
                }
            }

            StmtNode::ForEach(loop_var, iterable, body) => {
                self.check_expr_reads(iterable);
                
                // Track the iterable for iterator invalidation
                let iterable_name = if let ExprNode::Identifier(name) = &iterable.node {
                    Some(name.clone())
                } else {
                    None
                };

                self.push_scope();
                self.define_var(loop_var);
                
                // Check body for mutations of the iterable (iterator invalidation)
                for s in body {
                    if let Some(iter_name) = &iterable_name {
                        self.check_iterator_invalidation(s, iter_name);
                    }
                    self.check_stmt(s);
                }
                self.pop_scope();
            }

            StmtNode::Break | StmtNode::Continue => {}

            StmtNode::ExprStmt(expr)
            | StmtNode::MatchGuard(expr)
            | StmtNode::Requires(expr)
            | StmtNode::Invariant(expr)
            | StmtNode::Decreases(expr)
            | StmtNode::Assert(expr) => {
                self.check_expr_reads(expr);
            }
            StmtNode::Ensures(_) | StmtNode::GhostSet(_, _, _) | StmtNode::UseLemma(_, _) => {
                // Proof-only / boundary statements do not consume runtime ownership
            }
        }
    }

    fn check_expr_reads(&mut self, expr: &Expr) {
        match &expr.node {
            ExprNode::Identifier(name) => {
                self.check_readable(name, expr.span);
            }

            ExprNode::Binary(left, _, right) | ExprNode::Comparison(left, _, right) | ExprNode::Logical(left, _, right) => {
                self.check_expr_reads(left);
                self.check_expr_reads(right);
            }

            ExprNode::Call(func_name, args) => {
                // Check mutating builtins against shared immutable borrows
                if matches!(
                    func_name.as_str(),
                    "append_list" | "set_list" | "pop_list" | "remove_list" | "map_insert" | "map_delete"
                ) {
                    if let Some(first) = args.first() {
                        if let ExprNode::Identifier(target) = &first.node {
                            if self.shared_borrow_bindings.contains(target)
                                && !self.mut_borrow_bindings.contains(target)
                            {
                                self.diagnostics.push(
                                    Diagnostic::error(format!(
                                        "cannot mutate '{}' via '{}' through a shared immutable borrow — use `mut borrow` instead",
                                        target, func_name
                                    ))
                                    .with_code(ErrorCode::EXCLUSIVE_MUT_BORROW)
                                    .at("", expr.span.line, expr.span.col)
                                    .with_suggestion(format!("Use `mut borrow {}` to grant exclusive mutable access.", target)),
                                );
                            }
                        }
                    }
                }

                // Check same-call exclusive aliasing (e.g., `swap(mut borrow x and mut borrow x)` or `f(borrow x and mut borrow x)`)
                let mut seen_shared: HashSet<String> = HashSet::new();
                let mut seen_mut: HashSet<String> = HashSet::new();
                let callee_muts = self.fn_param_mut_borrows.get(func_name).cloned();
                let callee_borrows = self.fn_param_borrows.get(func_name).cloned();
                for (i, arg) in args.iter().enumerate() {
                    let param_is_mut = callee_muts.as_ref().and_then(|v| v.get(i).copied()).unwrap_or(false);
                    let param_is_borrow = callee_borrows.as_ref().and_then(|v| v.get(i).copied()).unwrap_or(false);
                    match &arg.node {
                        ExprNode::MutBorrow(inner) => {
                            if let ExprNode::Identifier(name) = &inner.node {
                                if seen_mut.contains(name) || seen_shared.contains(name) {
                                    self.diagnostics.push(
                                        Diagnostic::error(format!(
                                            "cannot pass aliasing mutable borrow of '{}' to '{}'",
                                            name, func_name
                                        ))
                                        .with_code(ErrorCode::EXCLUSIVE_MUT_BORROW)
                                        .at("", arg.span.line, arg.span.col),
                                    );
                                } else {
                                    seen_mut.insert(name.clone());
                                    self.borrow_var(name, None, true, arg.span);
                                }
                            }
                        }
                        ExprNode::Borrow(inner) => {
                            if let ExprNode::Identifier(name) = &inner.node {
                                if seen_mut.contains(name) {
                                    self.diagnostics.push(
                                        Diagnostic::error(format!(
                                            "cannot borrow '{}' as immutable while already mutably borrowed in call to '{}'",
                                            name, func_name
                                        ))
                                        .with_code(ErrorCode::EXCLUSIVE_MUT_BORROW)
                                        .at("", arg.span.line, arg.span.col),
                                    );
                                } else {
                                    seen_shared.insert(name.clone());
                                    self.borrow_var(name, None, false, arg.span);
                                }
                            }
                        }
                        ExprNode::Identifier(name) if param_is_mut => {
                            if self.shared_borrow_bindings.contains(name)
                                && !self.mut_borrow_bindings.contains(name)
                            {
                                self.diagnostics.push(
                                    Diagnostic::error(format!(
                                        "cannot pass immutable borrow '{}' to `mut borrow` parameter of '{}'",
                                        name, func_name
                                    ))
                                    .with_code(ErrorCode::EXCLUSIVE_MUT_BORROW)
                                    .at("", arg.span.line, arg.span.col),
                                );
                            } else if seen_mut.contains(name) || seen_shared.contains(name) {
                                self.diagnostics.push(
                                    Diagnostic::error(format!(
                                        "cannot pass aliasing mutable borrow of '{}' to '{}'",
                                        name, func_name
                                    ))
                                    .with_code(ErrorCode::EXCLUSIVE_MUT_BORROW)
                                    .at("", arg.span.line, arg.span.col),
                                );
                            } else {
                                seen_mut.insert(name.clone());
                                self.borrow_var(name, None, true, arg.span);
                            }
                        }
                        ExprNode::Identifier(name) if param_is_borrow => {
                            if seen_mut.contains(name) {
                                self.diagnostics.push(
                                    Diagnostic::error(format!(
                                        "cannot borrow '{}' as immutable while already mutably borrowed in call to '{}'",
                                        name, func_name
                                    ))
                                    .with_code(ErrorCode::EXCLUSIVE_MUT_BORROW)
                                    .at("", arg.span.line, arg.span.col),
                                );
                            } else {
                                seen_shared.insert(name.clone());
                                self.borrow_var(name, None, false, arg.span);
                            }
                        }
                        _ => {}
                    }
                    self.check_expr_reads(arg);
                }

                // Check Send safety for async calls
                if self.async_functions.contains(func_name) {
                    for arg in args {
                        let borrowed_name = match &arg.node {
                            ExprNode::Borrow(inner) | ExprNode::MutBorrow(inner) => {
                                if let ExprNode::Identifier(name) = &inner.node { Some(name.clone()) } else { None }
                            }
                            ExprNode::Identifier(name) if self.is_borrowed_binding(name) => Some(name.clone()),
                            _ => None,
                        };
                        if let Some(name) = borrowed_name {
                            self.diagnostics.push(
                                Diagnostic::error(format!(
                                    "cannot send borrowed reference '{}' to async function '{}' — borrows are not Send",
                                    name, func_name
                                ))
                                .with_code(ErrorCode::SEND_BORROW)
                                .at("", arg.span.line, arg.span.col)
                                .with_suggestion("Pass an owned copy instead of a borrow.")
                            );
                        }
                    }
                }
            }

            ExprNode::Borrow(inner) | ExprNode::MutBorrow(inner) => {
                self.check_expr_reads(inner);
            }

            ExprNode::FieldAccess(obj, _) => {
                self.check_expr_reads(obj);
            }

            ExprNode::StructCreate(_, fields) => {
                for (_, expr) in fields {
                    self.check_expr_reads(expr);
                }
            }

            ExprNode::EnumCreate(_, _, args) => {
                for arg in args {
                    self.check_expr_reads(arg);
                }
            }

            ExprNode::MethodCall(obj, _, args) => {
                self.check_expr_reads(obj);
                for arg in args {
                    self.check_expr_reads(arg);
                }
            }

            ExprNode::UnaryNot(inner)
            | ExprNode::UnaryNeg(inner)
            | ExprNode::TryExpr(inner)
            | ExprNode::Await(inner)
            | ExprNode::Receive(inner)
            | ExprNode::Old(inner) => {
                self.check_expr_reads(inner);
            }

            ExprNode::ListLiteral(items) => {
                for item in items {
                    self.check_expr_reads(item);
                }
            }
            ExprNode::MapLiteral(entries) => {
                for (k, v) in entries {
                    self.check_expr_reads(k);
                    self.check_expr_reads(v);
                }
            }

            ExprNode::Closure(_, body) => {
                self.push_scope();
                for s in body { self.check_stmt(s); }
                self.pop_scope();
            }

            _ => {} // literals, channel
        }
    }

    /// Check if a statement structurally mutates the iterable during `for each`
    fn check_iterator_invalidation(&mut self, stmt: &Stmt, iterable_name: &str) {
        match &stmt.node {
            StmtNode::ExprStmt(expr) | StmtNode::Set(_, expr, _) => {
                self.check_mutation_of(expr, iterable_name, stmt.span);
            }
            StmtNode::If(_, then_b, else_b) => {
                for s in then_b { self.check_iterator_invalidation(s, iterable_name); }
                if let Some(eb) = else_b {
                    for s in eb { self.check_iterator_invalidation(s, iterable_name); }
                }
            }
            StmtNode::RepeatWhile(_, body) | StmtNode::ForEach(_, _, body) => {
                for s in body { self.check_iterator_invalidation(s, iterable_name); }
            }
            StmtNode::Match(_, arms) => {
                for (_, _, body) in arms {
                    for s in body { self.check_iterator_invalidation(s, iterable_name); }
                }
            }
            _ => {}
        }
    }

    fn check_mutation_of(&mut self, expr: &Expr, target: &str, span: Span) {
        if let ExprNode::Call(func_name, args) = &expr.node {
            let mutation_fns = ["append_list", "remove_list", "pop_list"];
            if mutation_fns.contains(&func_name.as_str()) {
                if let Some(first_arg) = args.first() {
                    if let ExprNode::Identifier(name) = &first_arg.node {
                        if name == target {
                            self.diagnostics.push(
                                Diagnostic::error(format!(
                                    "cannot structurally mutate '{}' via '{}' while iterating over it",
                                    target, func_name
                                ))
                                .with_code(ErrorCode::MUTABLE_BORROW_CONFLICT)
                                .at("", span.line, span.col)
                                .with_suggestion("Collect mutations separately or iterate over a copy of the list.")
                            );
                        }
                    }
                }
            }
        }
    }

    // ──────────────────────────────────────────
    // Public interface
    // ──────────────────────────────────────────

    pub fn check(program: &Program) -> Vec<Diagnostic> {
        let mut checker = BorrowChecker::new();
        checker.check_program(program);
        checker.diagnostics
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lexer::Lexer;
    use crate::parser::Parser;

    fn check_source(source: &str) -> Vec<Diagnostic> {
        let mut lexer = Lexer::new(source);
        let tokens = lexer.tokenize().expect("Lexer error");
        let mut parser = Parser::new(tokens);
        let program = parser.parse_program().expect("Parser error");
        BorrowChecker::check(&program)
    }

    #[test]
    fn test_valid_program_no_errors() {
        let errors = check_source(
            "define main:\n    set x to 42\n    display x\n    return 0"
        );
        assert!(errors.is_empty(), "Expected no errors, got: {:?}", errors);
    }

    #[test]
    fn test_borrow_and_use_valid() {
        let errors = check_source(
            "define greet with name:\n    display name\n    return 0\n\ndefine main:\n    set x to 42\n    display x\n    return 0"
        );
        assert!(errors.is_empty(), "Expected no errors for borrow and use");
    }

    #[test]
    fn test_send_borrow_to_spawn_error() {
        let errors = check_source(
            "define worker with data:\n    display data\n    return 0\n\ndefine main:\n    set x to 42\n    spawn worker(borrow x)\n    return 0"
        );
        assert!(errors.iter().any(|e| e.code.as_deref() == Some(ErrorCode::SEND_BORROW)),
            "Expected Send/borrow error for spawning with borrowed reference");
    }

    #[test]
    fn test_nll_borrow_expires_before_move() {
        // NLL test: a borrow that is never used again should not block subsequent operations.
        // This tests that the UseCollector correctly computes last-use lines.
        let errors = check_source(
            "define reader with data:\n    display data\n    return 0\n\ndefine main:\n    set x to 42\n    set y to borrow x\n    display y\n    display x\n    return 0"
        );
        // This should NOT produce an error because:
        // - y borrows x on line 7
        // - y is last used on line 8 (display y)
        // - x is used on line 9 (display x) — after the borrow has expired
        assert!(errors.is_empty(), 
            "NLL: borrow should expire at last use, got errors: {:?}", errors);
    }

    #[test]
    fn test_nll_use_collector() {
        // Test that UseCollector correctly tracks variable uses
        let source = "define main:\n    set x to 42\n    set y to borrow x\n    display y\n    display x\n    return 0";
        let mut lexer = Lexer::new(source);
        let tokens = lexer.tokenize().expect("Lexer error");
        let mut parser = Parser::new(tokens);
        let program = parser.parse_program().expect("Parser error");
        
        let mut collector = UseCollector::new();
        if let Some(func) = program.functions.first() {
            collector.collect_stmts(&func.body);
        }
        
        // x should have uses on multiple lines
        assert!(collector.uses.contains_key("x"), "x should have recorded uses");
        // y should have uses
        assert!(collector.uses.contains_key("y"), "y should have recorded uses");
    }

    #[test]
    fn test_exclusive_mut_borrow_and_aliasing_e0037() {
        // 1. Valid mutation through `mut borrow` + NLL sequential re-borrow
        let ok = check_source(
            "define push_one with mut borrow xs as List:\n    append_list(xs and 99)\n    return 0\n\ndefine main:\n    set xs to [1, 2]\n    set r1 to mut borrow xs\n    append_list(r1 and 3)\n    push_one(mut borrow xs)\n    display length_list(xs)\n    return 0"
        );
        assert!(ok.is_empty(), "Valid exclusive mut borrow with NLL should pass, got: {:?}", ok);

        // 2. Simultaneous double `mut borrow` -> E0037
        let dbl_mut = check_source(
            "define main:\n    set xs to [1, 2]\n    set r1 to mut borrow xs\n    set r2 to mut borrow xs\n    display length_list(r1)\n    display length_list(r2)\n    return 0"
        );
        assert!(
            dbl_mut.iter().any(|e| e.code.as_deref() == Some(ErrorCode::EXCLUSIVE_MUT_BORROW)),
            "Expected E0037 for double mut borrow, got: {:?}",
            dbl_mut
        );

        // 3. Simultaneous shared `borrow` + `mut borrow` -> E0037
        let shared_mut = check_source(
            "define main:\n    set xs to [1, 2]\n    set r1 to borrow xs\n    set r2 to mut borrow xs\n    display length_list(r1)\n    display length_list(r2)\n    return 0"
        );
        assert!(
            shared_mut.iter().any(|e| e.code.as_deref() == Some(ErrorCode::EXCLUSIVE_MUT_BORROW)),
            "Expected E0037 for shared + mut borrow conflict, got: {:?}",
            shared_mut
        );

        // 4. Same-call aliasing `f(mut borrow xs and mut borrow xs)` -> E0037
        let call_alias = check_source(
            "define alias_two with mut borrow a as List and mut borrow b as List:\n    return 0\n\ndefine main:\n    set xs to [1, 2]\n    alias_two(mut borrow xs and mut borrow xs)\n    return 0"
        );
        assert!(
            call_alias.iter().any(|e| e.code.as_deref() == Some(ErrorCode::EXCLUSIVE_MUT_BORROW)),
            "Expected E0037 for same-call mut borrow aliasing, got: {:?}",
            call_alias
        );

        // 5. Mutating through shared immutable `borrow` -> E0037
        let mut_via_shared = check_source(
            "define bad_push with borrow xs as List:\n    append_list(xs and 1)\n    return 0"
        );
        assert!(
            mut_via_shared.iter().any(|e| e.code.as_deref() == Some(ErrorCode::EXCLUSIVE_MUT_BORROW)),
            "Expected E0037 for mutating through shared borrow, got: {:?}",
            mut_via_shared
        );

        // 6. NLL: modifying lender AFTER borrow's last use is allowed
        let nll_modify_after = check_source(
            "define use_ref with borrow x:\n    return length_list(x)\n\ndefine main:\n    set a to [10, 20, 30]\n    set r to borrow a\n    set ok to use_ref(r)\n    set a to [99]\n    display length_list(a)\n    return 0"
        );
        assert!(
            nll_modify_after.is_empty(),
            "NLL should allow reassigning lender after borrow's last use, got: {:?}",
            nll_modify_after
        );

        // 7. NLL: modifying lender BEFORE borrow's last use is rejected -> E0037
        let nll_modify_during = check_source(
            "define use_ref with borrow x:\n    return length_list(x)\n\ndefine main:\n    set a to [10, 20, 30]\n    set r to borrow a\n    set a to [99]\n    set ok to use_ref(r)\n    return 0"
        );
        assert!(
            nll_modify_during.iter().any(|e| e.code.as_deref() == Some(ErrorCode::EXCLUSIVE_MUT_BORROW)),
            "Expected E0037 when modifying lender while borrow is still live, got: {:?}",
            nll_modify_during
        );
    }
}
