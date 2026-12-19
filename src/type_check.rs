/// ErnosPlain Type Checker — Hindley-Milner type inference with unification
///
/// This module implements a real type system for ErnosPlain:
/// - Type variables for unknown types
/// - Constraint generation by walking the AST
/// - Unification algorithm to solve constraints
/// - Error reporting with source locations

use std::collections::HashMap;
use crate::ast::*;

/// Simple Levenshtein distance for fuzzy function name matching
fn levenshtein_distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let (m, n) = (a.len(), b.len());
    let mut dp = vec![vec![0usize; n + 1]; m + 1];
    for i in 0..=m { dp[i][0] = i; }
    for j in 0..=n { dp[0][j] = j; }
    for i in 1..=m {
        for j in 1..=n {
            let cost = if a[i-1] == b[j-1] { 0 } else { 1 };
            dp[i][j] = (dp[i-1][j] + 1).min(dp[i][j-1] + 1).min(dp[i-1][j-1] + cost);
        }
    }
    dp[m][n]
}

// ──────────────────────────────────────────────
// Core type representations
// ──────────────────────────────────────────────

/// A unique identifier for type variables
pub type TypeVarId = usize;

/// Monomorphic type — a concrete type or a type variable
#[derive(Debug, Clone, PartialEq)]
pub enum MonoType {
    Int,
    Float,
    Bool,
    Str,       // static string literal (&str in C terms)
    DynStr,    // heap-allocated string
    Unit,      // void / no value
    Never,     // unreachable (e.g., after return)
    Any,       // top type — unifies with everything (for heterogeneous container returns)

    /// An unresolved type variable, to be unified
    Var(TypeVarId),

    /// Named generic type parameter (e.g. `T`, `E`) — rigid inside its defining
    /// function/struct/enum and instantiated to fresh Vars at every use/call site
    TypeParam(String),

    /// Typed list: List(T) where T is the element type
    List(Box<MonoType>),

    /// Typed map: Map(K, V)
    Map(Box<MonoType>, Box<MonoType>),

    /// Function type: Fun(params, return_type)
    Fun(Vec<MonoType>, Box<MonoType>),

    /// Named struct with optional type arguments
    Struct(String, Vec<MonoType>),

    /// Named enum with optional type arguments  
    Enum(String, Vec<MonoType>),

    /// Borrowed reference to T
    Ref(Box<MonoType>),

    /// Exclusive mutable borrowed reference to T (`mut borrow x`)
    RefMut(Box<MonoType>),

    /// Dynamic trait object (`any Printable` / `dyn Printable`)
    TraitObj(String),

    /// Future<T> — result type of an async function
    Future(Box<MonoType>),
}

impl MonoType {
    /// Returns true if this type is or contains heap-allocated data
    pub fn is_heap_allocated(&self) -> bool {
        matches!(
            self,
            MonoType::DynStr
                | MonoType::List(_)
                | MonoType::Map(_, _)
                | MonoType::Struct(_, _)
                | MonoType::Enum(_, _)
                | MonoType::TraitObj(_)
        )
    }
    
    /// Human-readable name for error messages
    pub fn display_name(&self) -> String {
        match self {
            MonoType::Int => "Int".to_string(),
            MonoType::Float => "Float".to_string(),
            MonoType::Bool => "Bool".to_string(),
            MonoType::Str => "Str".to_string(),
            MonoType::DynStr => "DynStr".to_string(),
            MonoType::Unit => "Unit".to_string(),
            MonoType::Any => "Any".to_string(),
            MonoType::Never => "Never".to_string(),
            MonoType::Var(id) => format!("?T{}", id),
            MonoType::TypeParam(name) => name.clone(),
            MonoType::List(elem) => format!("List<{}>", elem.display_name()),
            MonoType::Map(k, v) => format!("Map<{}, {}>", k.display_name(), v.display_name()),
            MonoType::Fun(params, ret) => {
                let params_str: Vec<String> = params.iter().map(|p| p.display_name()).collect();
                format!("({}) -> {}", params_str.join(", "), ret.display_name())
            }
            MonoType::Struct(name, args) => {
                if args.is_empty() {
                    name.clone()
                } else {
                    let args_str: Vec<String> = args.iter().map(|a| a.display_name()).collect();
                    format!("{} of {}", name, args_str.join(" and "))
                }
            }
            MonoType::Enum(name, args) => {
                if args.is_empty() {
                    name.clone()
                } else {
                    let args_str: Vec<String> = args.iter().map(|a| a.display_name()).collect();
                    format!("{} of {}", name, args_str.join(" and "))
                }
            }
            MonoType::Ref(inner) => format!("borrow of {}", inner.display_name()),
            MonoType::RefMut(inner) => format!("mut borrow of {}", inner.display_name()),
            MonoType::TraitObj(name) => format!("any {}", name),
            MonoType::Future(inner) => format!("Future of {}", inner.display_name()),
        }
    }

    /// Returns true if this type can be safely sent to another thread (ownership transfer).
    /// Types that are NOT Send:
    /// - Ref(T): borrowed references point into another scope and cannot be transferred
    /// - Var(id): unresolved type variables — conservatively treated as Send
    ///
    /// Types that ARE Send:
    /// - All primitives (Int, Float, Bool, Str, DynStr, Unit, Never)
    /// - Any (top type, used for heterogeneous containers — values are owned)
    /// - List(T): owned list (mutable, but ownership transfers)
    /// - Fun: closures capture by value in ErnosPlain, so they are Send
    /// - Struct(name, args): owned struct value
    /// - Enum(name, args): owned enum value
    /// - Future(T): owned future handle
    pub fn is_send(&self) -> bool {
        match self {
            // Primitives are always Send — they are plain values (long long)
            MonoType::Int | MonoType::Float | MonoType::Bool 
            | MonoType::Str | MonoType::DynStr | MonoType::Unit 
            | MonoType::Never | MonoType::Any => true,

            // Unresolved type variables — conservatively allow Send
            // (will be resolved before codegen; if it resolves to Ref, the
            //  borrow checker catches it via SEND_BORROW)
            MonoType::Var(_) | MonoType::TypeParam(_) => true,

            // Owned containers: Send if the elements are Send
            // (prevents sending a List of borrowed references)
            MonoType::List(elem) => elem.is_send(),
            MonoType::Map(k, v) => k.is_send() && v.is_send(),

            // Closures: ErnosPlain captures by value, so closures are Send
            MonoType::Fun(_, _) => true,

            // Struct/Enum: Send because they are fully owned values
            // (all fields are owned — ErnosPlain structs cannot hold Ref fields)
            MonoType::Struct(_, _) => true,
            MonoType::Enum(_, _) => true,

            // Borrowed references are NOT Send — they point into the borrower's scope
            // and the referenced data may be freed when the scope exits
            MonoType::Ref(_) | MonoType::RefMut(_) => false,

            // Trait objects own their wrapped value (Send)
            MonoType::TraitObj(_) => true,

            // Futures: Send — they are owned handles to async results
            MonoType::Future(_) => true,
        }
    }

    /// Returns true if this type can be safely shared (by reference) between threads.
    /// A type T is Sync if &T is Send.
    /// In ErnosPlain, Ref(T) represents a shared reference.
    /// Types that are NOT Sync:
    /// - List(T): mutable container, not safe to share without synchronization
    /// - Struct/Enum: mutable fields, not safe to share
    /// Types that ARE Sync:
    /// - All primitives (immutable values)
    /// - Str (immutable string pointer)
    pub fn is_sync(&self) -> bool {
        match self {
            // Primitives are Sync — they are immutable values
            MonoType::Int | MonoType::Float | MonoType::Bool
            | MonoType::Str | MonoType::Unit | MonoType::Never => true,

            // DynStr: heap-allocated but in ErnosPlain strings are effectively immutable
            // once created (no mutation API), so they are Sync
            MonoType::DynStr => true,

            // Any: conservatively Sync (might be a primitive at runtime)
            MonoType::Any => true,

            // Unresolved type variables / generic type params — conservatively Sync
            MonoType::Var(_) | MonoType::TypeParam(_) => true,

            // Lists and Maps are NOT Sync — they are mutable containers
            MonoType::List(_) | MonoType::Map(_, _) => false,

            // Closures: not Sync (could capture mutable state)
            MonoType::Fun(_, _) => false,

            // Structs/Enums: not Sync — fields can be mutated
            MonoType::Struct(_, _) => false,
            MonoType::Enum(_, _) => false,

            // Borrowed references: Sync if the inner type is Sync
            MonoType::Ref(inner) => inner.is_sync(),
            MonoType::RefMut(_) | MonoType::TraitObj(_) => false,

            // Futures: not Sync (one-shot consumption)
            MonoType::Future(_) => false,
        }
    }
}

// ──────────────────────────────────────────────
// Type error
// ──────────────────────────────────────────────

#[derive(Debug, Clone)]
pub struct TypeError {
    pub message: String,
    pub span: Span,
    pub hint: Option<String>,
}

impl TypeError {
    fn new(message: String, span: Span) -> Self {
        Self { message, span, hint: None }
    }
    
    fn with_hint(message: String, span: Span, hint: String) -> Self {
        Self { message, span, hint: Some(hint) }
    }
}

impl std::fmt::Display for TypeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Type error at line {}:{}: {}", self.span.line, self.span.col, self.message)?;
        if let Some(hint) = &self.hint {
            write!(f, "\n  hint: {}", hint)?;
        }
        Ok(())
    }
}

// ──────────────────────────────────────────────
// Substitution table (type variable → resolved type)
// ──────────────────────────────────────────────

#[derive(Debug, Clone)]
pub struct Substitution {
    bindings: HashMap<TypeVarId, MonoType>,
}

impl Substitution {
    fn new() -> Self {
        Self { bindings: HashMap::new() }
    }

    /// Apply substitution to a type, resolving all bound type variables
    fn apply(&self, ty: &MonoType) -> MonoType {
        match ty {
            MonoType::Var(id) => {
                if let Some(bound) = self.bindings.get(id) {
                    // Follow the chain — the bound type might also contain variables
                    self.apply(bound)
                } else {
                    ty.clone()
                }
            }
            MonoType::List(elem) => MonoType::List(Box::new(self.apply(elem))),
            MonoType::Map(k, v) => MonoType::Map(Box::new(self.apply(k)), Box::new(self.apply(v))),
            MonoType::Fun(params, ret) => MonoType::Fun(
                params.iter().map(|p| self.apply(p)).collect(),
                Box::new(self.apply(ret)),
            ),
            MonoType::Struct(name, args) => MonoType::Struct(
                name.clone(),
                args.iter().map(|a| self.apply(a)).collect(),
            ),
            MonoType::Enum(name, args) => MonoType::Enum(
                name.clone(),
                args.iter().map(|a| self.apply(a)).collect(),
            ),
            MonoType::Ref(inner) => MonoType::Ref(Box::new(self.apply(inner))),
            MonoType::RefMut(inner) => MonoType::RefMut(Box::new(self.apply(inner))),
            MonoType::TraitObj(n) => MonoType::TraitObj(n.clone()),
            MonoType::Future(inner) => MonoType::Future(Box::new(self.apply(inner))),
            // Primitive types are not affected by substitution
            _ => ty.clone(),
        }
    }

    /// Bind a type variable to a type, with occurs check
    fn bind(&mut self, var: TypeVarId, ty: &MonoType) -> Result<(), TypeError> {
        if let MonoType::Var(id) = ty {
            if *id == var {
                // X = X, trivially true
                return Ok(());
            }
        }
        
        // Occurs check: prevent infinite types like T = List(T)
        if self.occurs_in(var, ty) {
            return Err(TypeError::new(
                format!("Infinite type: ?T{} occurs in {}", var, self.apply(ty).display_name()),
                Span::default(),
            ));
        }
        
        self.bindings.insert(var, ty.clone());
        Ok(())
    }

    /// Check if a type variable occurs anywhere in a type
    fn occurs_in(&self, var: TypeVarId, ty: &MonoType) -> bool {
        let resolved = self.apply(ty);
        match &resolved {
            MonoType::Var(id) => *id == var,
            MonoType::List(elem) => self.occurs_in(var, elem),
            MonoType::Map(k, v) => self.occurs_in(var, k) || self.occurs_in(var, v),
            MonoType::Fun(params, ret) => {
                params.iter().any(|p| self.occurs_in(var, p)) || self.occurs_in(var, ret)
            }
            MonoType::Struct(_, args) | MonoType::Enum(_, args) => {
                args.iter().any(|a| self.occurs_in(var, a))
            }
            MonoType::Ref(inner) | MonoType::RefMut(inner) | MonoType::Future(inner) => self.occurs_in(var, inner),
            _ => false,
        }
    }
}

// ──────────────────────────────────────────────
// Unification
// ──────────────────────────────────────────────

/// Unify two types, updating the substitution table.
/// Returns an error if the types are incompatible.
fn unify(subst: &mut Substitution, t1: &MonoType, t2: &MonoType, span: Span) -> Result<(), TypeError> {
    let t1 = subst.apply(t1);
    let t2 = subst.apply(t2);

    match (&t1, &t2) {
        // Same primitive types
        (MonoType::Int, MonoType::Int) => Ok(()),
        (MonoType::Float, MonoType::Float) => Ok(()),
        (MonoType::Bool, MonoType::Bool) => Ok(()),
        (MonoType::Str, MonoType::Str) => Ok(()),
        (MonoType::DynStr, MonoType::DynStr) => Ok(()),
        (MonoType::Unit, MonoType::Unit) => Ok(()),
        (MonoType::Never, _) => Ok(()), // Never unifies with anything (bottom type)
        (_, MonoType::Never) => Ok(()),

        // Any unifies with everything (top type for heterogeneous containers)
        (MonoType::Any, _) => Ok(()),
        (_, MonoType::Any) => Ok(()),
        
        // Str and DynStr are compatible (string coercion)
        (MonoType::Str, MonoType::DynStr) | (MonoType::DynStr, MonoType::Str) => Ok(()),
        
        // Int and Bool are compatible (ErnosPlain uses int for booleans)
        (MonoType::Int, MonoType::Bool) | (MonoType::Bool, MonoType::Int) => Ok(()),

        // NOTE: Int ↔ Float and Int ↔ List coercions are intentionally NOT here:
        // Float is IEEE-754 bit-punned inside long long (passing Int as Float
        // produces denormal garbage), and List is a heap EpList* (passing Int
        // as List segfaults). Mixed Int/Float arithmetic & comparison are
        // explicitly widened by codegen instead.

        // Type variable binding
        (MonoType::Var(id), _) => subst.bind(*id, &t2),
        (_, MonoType::Var(id)) => subst.bind(*id, &t1),

        // Rigid generic type parameter (inside its own generic declaration)
        (MonoType::TypeParam(a), MonoType::TypeParam(b)) if a == b => Ok(()),

        // Structural types
        (MonoType::List(e1), MonoType::List(e2)) => unify(subst, e1, e2, span),
        (MonoType::Map(k1, v1), MonoType::Map(k2, v2)) => {
            unify(subst, k1, k2, span)?;
            unify(subst, v1, v2, span)
        }
        // Backwards compatibility with legacy untyped `create_map()` (typed as Int)
        (MonoType::Map(_, _), MonoType::Int) | (MonoType::Int, MonoType::Map(_, _)) => Ok(()),
        
        (MonoType::Fun(p1, r1), MonoType::Fun(p2, r2)) => {
            if p1.len() != p2.len() {
                return Err(TypeError::new(
                    format!("Function argument count mismatch: expected {}, found {}", p1.len(), p2.len()),
                    span,
                ));
            }
            for (a, b) in p1.iter().zip(p2.iter()) {
                unify(subst, a, b, span)?;
            }
            unify(subst, r1, r2, span)
        }
        
        (MonoType::Struct(n1, a1), MonoType::Struct(n2, a2)) => {
            if n1 != n2 {
                return Err(TypeError::new(
                    format!("Type mismatch: expected {}, found {}", n1, n2),
                    span,
                ));
            }
            for (a, b) in a1.iter().zip(a2.iter()) {
                unify(subst, a, b, span)?;
            }
            Ok(())
        }
        
        (MonoType::Enum(n1, a1), MonoType::Enum(n2, a2)) => {
            if n1 != n2 {
                return Err(TypeError::new(
                    format!("Type mismatch: expected {}, found {}", n1, n2),
                    span,
                ));
            }
            for (a, b) in a1.iter().zip(a2.iter()) {
                unify(subst, a, b, span)?;
            }
            Ok(())
        }
        
        (MonoType::Ref(i1), MonoType::Ref(i2)) => unify(subst, i1, i2, span),
        (MonoType::RefMut(i1), MonoType::RefMut(i2)) => unify(subst, i1, i2, span),
        // Mutable borrow coerces cleanly to shared immutable borrow
        (MonoType::RefMut(i1), MonoType::Ref(i2)) => unify(subst, i1, i2, span),
        (MonoType::TraitObj(n1), MonoType::TraitObj(n2)) if n1 == n2 => Ok(()),
        (MonoType::Future(i1), MonoType::Future(i2)) => unify(subst, i1, i2, span),

        // Incompatible types
        _ => Err(TypeError::new(
            format!("Type mismatch: expected {}, found {}", t1.display_name(), t2.display_name()),
            span,
        )),
    }
}

// ──────────────────────────────────────────────
// Type checker
// ──────────────────────────────────────────────

/// Structured goal metadata for a typed hole (`?`, `todo`, `to be decided`),
/// inspired by Rattle/AnTT agent-friendly hole diagnostics.
#[derive(Debug, Clone)]
pub struct HoleInfo {
    pub span: Span,
    pub hint: Option<String>,
    pub fn_name: String,
    pub expected_type: String,
    pub locals: Vec<(String, String)>,
    pub contracts: Vec<String>,
}

struct PendingHole {
    span: Span,
    hint: Option<String>,
    fn_name: String,
    expected_var: MonoType,
    locals: Vec<(String, MonoType)>,
    contracts: Vec<String>,
}

pub struct TypeChecker {
    subst: Substitution,
    next_var: TypeVarId,
    /// Variable → type for the current scope
    env: Vec<HashMap<String, MonoType>>,
    /// Function name → (param types, return type)
    func_types: HashMap<String, (Vec<MonoType>, MonoType)>,
    /// Struct name → field definitions
    struct_defs: HashMap<String, Vec<(String, MonoType)>>,
    /// Struct name → declared generic type parameters (e.g. ["T"])
    struct_type_params: HashMap<String, Vec<String>>,
    /// Enum name → variant definitions
    enum_defs: HashMap<String, Vec<(String, Vec<(String, MonoType)>)>>,
    /// Enum name → declared generic type parameters (e.g. ["T", "E"])
    enum_type_params: HashMap<String, Vec<String>>,
    /// Variant name → enum name (quick lookup)
    variant_to_enum: HashMap<String, String>,
    /// Active generic type parameter names in scope while lowering annotations
    active_type_params: Vec<String>,
    /// Method (struct_name, method_name) → (param types, return type)
    method_types: HashMap<(String, String), (Vec<MonoType>, MonoType)>,
    /// Trait name → method signatures: (method_name, param_types, return_type)
    trait_defs: HashMap<String, Vec<(String, Vec<MonoType>, MonoType)>>,
    /// Trait name → declared associated type names (e.g. `type Item`)
    trait_assoc_types: HashMap<String, Vec<String>>,
    /// Active associated type bindings while checking a `TraitImpl` (`Item -> Int`)
    active_assoc_types: HashMap<String, MonoType>,
    /// (trait_name, for_type)
    trait_impls: std::collections::HashSet<(String, String)>,
    /// Return expression types collected during an unannotated function for HM let-generalization.
    collected_return_types: Vec<MonoType>,
    /// Collected errors (we continue checking even after errors)
    pub errors: Vec<TypeError>,
    /// Collected warnings
    pub warnings: Vec<TypeError>,
    /// Resolved typed holes (`?`, `todo`, `to be decided`) with inferred goal types
    pub holes: Vec<HoleInfo>,
    /// Holes recorded while checking the current function/method before substitution finishes
    pending_holes: Vec<PendingHole>,
    /// Name of the function or method currently being checked
    current_fn_name: String,
    /// Human-readable summary of active contracts in the current function/method
    current_fn_contracts: Vec<String>,
    /// Variables bound to closures (for call resolution)
    closure_names: std::collections::HashSet<String>,
    /// Declared return type of the function/method currently being checked.
    /// `Some` only when the function has an explicit `returning` annotation —
    /// inferred-return functions are left unconstrained to preserve self-hosting.
    current_return_type: Option<MonoType>,
}

impl TypeChecker {
    pub fn new() -> Self {
        Self {
            subst: Substitution::new(),
            next_var: 0,
            env: vec![HashMap::new()],
            func_types: HashMap::new(),
            struct_defs: HashMap::new(),
            struct_type_params: HashMap::new(),
            enum_defs: HashMap::new(),
            enum_type_params: HashMap::new(),
            variant_to_enum: HashMap::new(),
            active_type_params: Vec::new(),
            method_types: HashMap::new(),
            trait_defs: HashMap::new(),
            trait_assoc_types: HashMap::new(),
            active_assoc_types: HashMap::new(),
            trait_impls: std::collections::HashSet::new(),
            collected_return_types: Vec::new(),
            errors: Vec::new(),
            warnings: Vec::new(),
            holes: Vec::new(),
            pending_holes: Vec::new(),
            current_fn_name: String::new(),
            current_fn_contracts: Vec::new(),
            closure_names: std::collections::HashSet::new(),
            current_return_type: None,
        }
    }

    /// Generate a fresh type variable
    fn fresh_var(&mut self) -> MonoType {
        let id = self.next_var;
        self.next_var += 1;
        MonoType::Var(id)
    }

    /// Instantiate a function type scheme with fresh type variables.
    /// Replaces both `Var(id)` and `TypeParam(name)` so each call site gets
    /// independent type variables (let-generalization + explicit `<T>` generics).
    fn instantiate(&mut self, param_types: &[MonoType], ret_type: &MonoType) -> (Vec<MonoType>, MonoType) {
        let mut var_ids = std::collections::HashSet::new();
        let mut tp_names = std::collections::HashSet::new();
        for pt in param_types {
            self.collect_vars(pt, &mut var_ids);
            self.collect_type_params(pt, &mut tp_names);
        }
        self.collect_vars(ret_type, &mut var_ids);
        self.collect_type_params(ret_type, &mut tp_names);

        if var_ids.is_empty() && tp_names.is_empty() {
            return (param_types.to_vec(), ret_type.clone());
        }

        let mut mapping: HashMap<TypeVarId, MonoType> = HashMap::new();
        for id in var_ids {
            mapping.insert(id, self.fresh_var());
        }
        let mut tp_mapping: HashMap<String, MonoType> = HashMap::new();
        for name in tp_names {
            tp_mapping.insert(name, self.fresh_var());
        }

        let new_params: Vec<MonoType> = param_types.iter()
            .map(|pt| {
                let s1 = self.substitute_vars(pt, &mapping);
                self.substitute_type_params(&s1, &tp_mapping)
            })
            .collect();
        let s_ret = self.substitute_vars(ret_type, &mapping);
        let new_ret = self.substitute_type_params(&s_ret, &tp_mapping);
        (new_params, new_ret)
    }

    fn collect_type_params(&self, ty: &MonoType, names: &mut std::collections::HashSet<String>) {
        match ty {
            MonoType::TypeParam(n) => { names.insert(n.clone()); }
            MonoType::List(elem) => self.collect_type_params(elem, names),
            MonoType::Map(k, v) => {
                self.collect_type_params(k, names);
                self.collect_type_params(v, names);
            }
            MonoType::Fun(params, ret) => {
                for p in params { self.collect_type_params(p, names); }
                self.collect_type_params(ret, names);
            }
            MonoType::Ref(inner) | MonoType::RefMut(inner) | MonoType::Future(inner) => self.collect_type_params(inner, names),
            MonoType::Struct(_, args) | MonoType::Enum(_, args) => {
                for a in args { self.collect_type_params(a, names); }
            }
            _ => {}
        }
    }

    fn substitute_type_params(&self, ty: &MonoType, mapping: &HashMap<String, MonoType>) -> MonoType {
        if mapping.is_empty() {
            return ty.clone();
        }
        match ty {
            MonoType::TypeParam(n) => mapping.get(n).cloned().unwrap_or_else(|| ty.clone()),
            MonoType::List(elem) => MonoType::List(Box::new(self.substitute_type_params(elem, mapping))),
            MonoType::Map(k, v) => MonoType::Map(
                Box::new(self.substitute_type_params(k, mapping)),
                Box::new(self.substitute_type_params(v, mapping)),
            ),
            MonoType::Fun(params, ret) => MonoType::Fun(
                params.iter().map(|p| self.substitute_type_params(p, mapping)).collect(),
                Box::new(self.substitute_type_params(ret, mapping)),
            ),
            MonoType::Ref(inner) => MonoType::Ref(Box::new(self.substitute_type_params(inner, mapping))),
            MonoType::RefMut(inner) => MonoType::RefMut(Box::new(self.substitute_type_params(inner, mapping))),
            MonoType::Future(inner) => MonoType::Future(Box::new(self.substitute_type_params(inner, mapping))),
            MonoType::Struct(name, args) => MonoType::Struct(
                name.clone(),
                args.iter().map(|a| self.substitute_type_params(a, mapping)).collect(),
            ),
            MonoType::Enum(name, args) => MonoType::Enum(
                name.clone(),
                args.iter().map(|a| self.substitute_type_params(a, mapping)).collect(),
            ),
            _ => ty.clone(),
        }
    }

    /// Collect all Var IDs in a MonoType
    fn collect_vars(&self, ty: &MonoType, ids: &mut std::collections::HashSet<TypeVarId>) {
        match ty {
            MonoType::Var(id) => { ids.insert(*id); }
            MonoType::List(elem) => self.collect_vars(elem, ids),
            MonoType::Map(k, v) => {
                self.collect_vars(k, ids);
                self.collect_vars(v, ids);
            }
            MonoType::Fun(params, ret) => {
                for p in params { self.collect_vars(p, ids); }
                self.collect_vars(ret, ids);
            }
            MonoType::Ref(inner) | MonoType::RefMut(inner) => self.collect_vars(inner, ids),
            MonoType::Future(inner) => self.collect_vars(inner, ids),
            MonoType::Struct(_, args) | MonoType::Enum(_, args) => {
                for a in args { self.collect_vars(a, ids); }
            }
            _ => {} // Int, Float, Bool, Str, DynStr, Unit, Any, Never
        }
    }

    /// Replace Var IDs according to a mapping
    fn substitute_vars(&self, ty: &MonoType, mapping: &HashMap<TypeVarId, MonoType>) -> MonoType {
        match ty {
            MonoType::Var(id) => {
                if let Some(replacement) = mapping.get(id) {
                    replacement.clone()
                } else {
                    ty.clone()
                }
            }
            MonoType::List(elem) => MonoType::List(Box::new(self.substitute_vars(elem, mapping))),
            MonoType::Map(k, v) => MonoType::Map(
                Box::new(self.substitute_vars(k, mapping)),
                Box::new(self.substitute_vars(v, mapping)),
            ),
            MonoType::Fun(params, ret) => {
                let new_params: Vec<MonoType> = params.iter()
                    .map(|p| self.substitute_vars(p, mapping))
                    .collect();
                MonoType::Fun(new_params, Box::new(self.substitute_vars(ret, mapping)))
            }
            MonoType::Ref(inner) => MonoType::Ref(Box::new(self.substitute_vars(inner, mapping))),
            MonoType::RefMut(inner) => MonoType::RefMut(Box::new(self.substitute_vars(inner, mapping))),
            MonoType::Future(inner) => MonoType::Future(Box::new(self.substitute_vars(inner, mapping))),
            MonoType::Struct(name, args) => {
                let new_args: Vec<MonoType> = args.iter()
                    .map(|a| self.substitute_vars(a, mapping))
                    .collect();
                MonoType::Struct(name.clone(), new_args)
            }
            MonoType::Enum(name, args) => {
                let new_args: Vec<MonoType> = args.iter()
                    .map(|a| self.substitute_vars(a, mapping))
                    .collect();
                MonoType::Enum(name.clone(), new_args)
            }
            _ => ty.clone(), // Int, Float, Bool, Str, DynStr, Unit, Any, Never
        }
    }

    /// Push a new scope
    fn push_scope(&mut self) {
        self.env.push(HashMap::new());
    }

    /// Pop the current scope
    fn pop_scope(&mut self) {
        self.env.pop();
    }

    /// Look up a variable in all scopes (innermost first)
    fn lookup(&self, name: &str) -> Option<MonoType> {
        for scope in self.env.iter().rev() {
            if let Some(ty) = scope.get(name) {
                return Some(ty.clone());
            }
        }
        None
    }

    /// Define a variable in the current scope
    fn define(&mut self, name: String, ty: MonoType) {
        if let Some(scope) = self.env.last_mut() {
            scope.insert(name, ty);
        }
    }

    /// Convert a TypeAnnotation (from the AST) to a MonoType
    fn annotation_to_mono(&mut self, ann: &TypeAnnotation) -> MonoType {
        match ann {
            TypeAnnotation::Int => MonoType::Int,
            TypeAnnotation::Float => MonoType::Float,
            TypeAnnotation::Bool => MonoType::Bool,
            TypeAnnotation::Str => MonoType::Str,
            TypeAnnotation::DynStr => MonoType::DynStr,
            TypeAnnotation::List => MonoType::List(Box::new(self.fresh_var())),
            TypeAnnotation::UserDefined(name) => {
                if name == "Any" {
                    MonoType::Any
                } else if name == "Map" {
                    MonoType::Map(Box::new(self.fresh_var()), Box::new(self.fresh_var()))
                } else if let Some(assoc_t) = self.active_assoc_types.get(name).cloned() {
                    assoc_t
                } else if self.active_type_params.iter().any(|tp| tp == name) {
                    MonoType::TypeParam(name.clone())
                } else if self.trait_defs.contains_key(name) {
                    MonoType::TraitObj(name.clone())
                } else if self.enum_defs.contains_key(name) {
                    MonoType::Enum(name.clone(), vec![])
                } else {
                    MonoType::Struct(name.clone(), vec![])
                }
            }
            TypeAnnotation::TraitObj(name) => MonoType::TraitObj(name.clone()),
            TypeAnnotation::Generic(name, args) => {
                let mono_args: Vec<MonoType> = args.iter().map(|a| self.annotation_to_mono(a)).collect();
                if name == "List" {
                    let elem = mono_args.into_iter().next().unwrap_or_else(|| self.fresh_var());
                    MonoType::List(Box::new(elem))
                } else if name == "Map" {
                    let mut it = mono_args.into_iter();
                    let k = it.next().unwrap_or_else(|| self.fresh_var());
                    let v = it.next().unwrap_or_else(|| self.fresh_var());
                    MonoType::Map(Box::new(k), Box::new(v))
                } else if self.enum_defs.contains_key(name) {
                    MonoType::Enum(name.clone(), mono_args)
                } else {
                    MonoType::Struct(name.clone(), mono_args)
                }
            }
        }
    }

    /// Unify two types with awareness of dynamic trait object coercion (`Struct`/`Enum` -> `any Trait`).
    fn unify_types(&mut self, found: &MonoType, expected: &MonoType, span: Span) -> Result<(), TypeError> {
        let f = self.subst.apply(found);
        let e = self.subst.apply(expected);
        match (&f, &e) {
            (MonoType::Struct(s, _), MonoType::TraitObj(t))
            | (MonoType::Enum(s, _), MonoType::TraitObj(t)) => {
                if self.trait_impls.contains(&(t.clone(), s.clone())) {
                    return Ok(());
                }
                return Err(TypeError::new(
                    format!("Type '{}' does not implement trait '{}'", s, t),
                    span,
                ));
            }
            (MonoType::TraitObj(t), MonoType::Struct(s, _))
            | (MonoType::TraitObj(t), MonoType::Enum(s, _)) => {
                if self.trait_impls.contains(&(t.clone(), s.clone())) {
                    return Ok(());
                }
                return Err(TypeError::new(
                    format!("Type '{}' does not implement trait '{}'", s, t),
                    span,
                ));
            }
            _ => {}
        }
        unify(&mut self.subst, &f, &e, span)
    }

    /// Record an error without stopping
    fn error(&mut self, message: String, span: Span) {
        self.errors.push(TypeError::new(message, span));
    }
    
    fn error_with_hint(&mut self, message: String, span: Span, hint: String) {
        self.errors.push(TypeError::with_hint(message, span, hint));
    }

    // ──────────────────────────────────────────
    // Phase 1: Register all declarations
    // ──────────────────────────────────────────

    fn register_declarations(&mut self, program: &Program) {
        // Register struct definitions (with active generic type params)
        for sd in &program.struct_defs {
            self.struct_type_params.insert(sd.name.clone(), sd.type_params.clone());
            self.active_type_params = sd.type_params.clone();
            let fields: Vec<(String, MonoType)> = sd.fields.iter()
                .map(|(name, ann, _)| (name.clone(), self.annotation_to_mono(ann)))
                .collect();
            self.active_type_params.clear();
            self.struct_defs.insert(sd.name.clone(), fields);
        }

        // Register enum definitions — two passes to support recursive types
        // Pass 1: register enum names so annotation_to_mono can see them
        for ed in &program.enum_defs {
            self.enum_defs.insert(ed.name.clone(), vec![]);
            self.enum_type_params.insert(ed.name.clone(), ed.type_params.clone());
            for (vname, _) in &ed.variants {
                self.variant_to_enum.insert(vname.clone(), ed.name.clone());
            }
        }
        // Pass 2: populate variant fields (now self-referential & generic fields resolve correctly)
        for ed in &program.enum_defs {
            self.active_type_params = ed.type_params.clone();
            let variants: Vec<(String, Vec<(String, MonoType)>)> = ed.variants.iter()
                .map(|(vname, fields)| {
                    let mono_fields: Vec<(String, MonoType)> = fields.iter()
                        .map(|(fname, ann)| (fname.clone(), self.annotation_to_mono(ann)))
                        .collect();
                    (vname.clone(), mono_fields)
                })
                .collect();
            self.active_type_params.clear();
            self.enum_defs.insert(ed.name.clone(), variants);
        }

        // Pre-register trait names & associated type declarations so function signatures can reference `any Trait` / `Trait`
        for td in &program.trait_defs {
            self.trait_defs.insert(td.name.clone(), vec![]);
            self.trait_assoc_types.insert(td.name.clone(), td.associated_types.clone());
        }

        // Register function signatures (with active generic type params)
        for func in &program.functions {
            self.active_type_params = func.type_params.clone();
            let param_types: Vec<MonoType> = func.params.iter()
                .map(|(pname, is_borrowed, ann)| {
                    let base = if let Some(a) = ann {
                        self.annotation_to_mono(a)
                    } else {
                        self.fresh_var()
                    };
                    if func.mut_borrow_params.contains(pname) {
                        MonoType::RefMut(Box::new(base))
                    } else if *is_borrowed {
                        MonoType::Ref(Box::new(base))
                    } else {
                        base
                    }
                })
                .collect();
            
            let ret_type = if let Some(ann) = &func.return_type {
                self.annotation_to_mono(ann)
            } else {
                self.fresh_var()
            };
            self.active_type_params.clear();
            self.func_types.insert(func.name.clone(), (param_types, ret_type));
        }

        // Register built-in functions FIRST so they can't be shadowed
        // by untyped external defines from imported modules.
        self.register_builtins();

        // Register external function signatures.
        // Skip externals that shadow a builtin unless they have explicit type annotations
        // (which would indicate an intentional override with a more specific type).
        for ext in &program.externals {
            let has_annotations = ext.params.iter().any(|(_, _, ann)| ann.is_some())
                || ext.return_type.is_some();
            if !has_annotations && self.func_types.contains_key(&ext.name) {
                // Untyped external that shadows a known builtin — skip to preserve
                // the builtin's proper types (e.g., ep_sha1: Str -> DynStr).
                continue;
            }

            let param_types: Vec<MonoType> = ext.params.iter()
                .map(|(_, is_borrowed, ann)| {
                    let base = if let Some(a) = ann {
                        self.annotation_to_mono(a)
                    } else {
                        self.fresh_var()
                    };
                    if *is_borrowed {
                        MonoType::Ref(Box::new(base))
                    } else {
                        base
                    }
                })
                .collect();
            
            let ret_type = if let Some(ann) = &ext.return_type {
                self.annotation_to_mono(ann)
            } else {
                self.fresh_var()
            };
            
            self.func_types.insert(ext.name.clone(), (param_types, ret_type));
        }

        // Register method signatures
        for md in &program.method_defs {
            let param_types: Vec<MonoType> = md.params.iter()
                .map(|(_, is_borrowed, ann)| {
                    let base = if let Some(a) = ann {
                        self.annotation_to_mono(a)
                    } else {
                        self.fresh_var()
                    };
                    if *is_borrowed { MonoType::Ref(Box::new(base)) } else { base }
                })
                .collect();
            
            let ret_type = if let Some(ann) = &md.return_type {
                self.annotation_to_mono(ann)
            } else {
                self.fresh_var()
            };
            
            self.method_types.insert(
                (md.struct_name.clone(), md.name.clone()),
                (param_types, ret_type),
            );
        }

        // Register trait definitions (allowing associated type names as type params inside trait signatures)
        for td in &program.trait_defs {
            let saved_tps = std::mem::replace(&mut self.active_type_params, td.associated_types.clone());
            let methods: Vec<(String, Vec<MonoType>, MonoType)> = td.method_signatures.iter()
                .map(|(name, params, ret_ann)| {
                    let param_types: Vec<MonoType> = params.iter()
                        .map(|(_, is_borrowed, ann)| {
                            let base = if let Some(a) = ann {
                                self.annotation_to_mono(a)
                            } else {
                                self.fresh_var()
                            };
                            if *is_borrowed { MonoType::Ref(Box::new(base)) } else { base }
                        })
                        .collect();
                    let ret_type = if let Some(ann) = ret_ann {
                        self.annotation_to_mono(ann)
                    } else {
                        MonoType::Unit
                    };
                    (name.clone(), param_types, ret_type)
                })
                .collect();
            self.active_type_params = saved_tps;
            self.trait_defs.insert(td.name.clone(), methods);
        }

        // Register trait implementation methods as regular methods (with associated type bindings active)
        for ti in &program.trait_impls {
            self.trait_impls.insert((ti.trait_name.clone(), ti.for_type.clone()));
            let saved_assoc = std::mem::take(&mut self.active_assoc_types);
            for (aname, aty) in &ti.associated_types {
                let mono = self.annotation_to_mono(aty);
                self.active_assoc_types.insert(aname.clone(), mono);
            }
            for func in &ti.methods {
                let param_types: Vec<MonoType> = func.params.iter()
                    .map(|(_, is_borrowed, ann)| {
                        let base = if let Some(a) = ann {
                            self.annotation_to_mono(a)
                        } else {
                            self.fresh_var()
                        };
                        if *is_borrowed { MonoType::Ref(Box::new(base)) } else { base }
                    })
                    .collect();
                let ret_type = if let Some(ann) = &func.return_type {
                    self.annotation_to_mono(ann)
                } else {
                    self.fresh_var()
                };
                self.method_types.insert(
                    (ti.for_type.clone(), func.name.clone()),
                    (param_types, ret_type),
                );
            }
            self.active_assoc_types = saved_assoc;
        }
    }

    fn register_builtins(&mut self) {
        // List operations — pre-compute fresh vars to avoid borrow checker issues
        let v0 = self.fresh_var();
        self.func_types.insert("create_list".into(), (vec![], MonoType::List(Box::new(v0))));
        
        let v1 = self.fresh_var();
        let v2 = self.fresh_var();
        self.func_types.insert("append_list".into(), (vec![MonoType::List(Box::new(v1)), v2], MonoType::Int));
        
        let v3 = self.fresh_var();
        self.func_types.insert("get_list".into(), (vec![MonoType::List(Box::new(v3)), MonoType::Int], MonoType::Any));
        
        let v5 = self.fresh_var();
        let v6 = self.fresh_var();
        self.func_types.insert("set_list".into(), (vec![MonoType::List(Box::new(v5)), MonoType::Int, v6], MonoType::Int));
        
        let v7 = self.fresh_var();
        self.func_types.insert("length_list".into(), (vec![MonoType::List(Box::new(v7))], MonoType::Int));
        
        let v8 = self.fresh_var();
        self.func_types.insert("remove_list".into(), (vec![MonoType::List(Box::new(v8)), MonoType::Int], MonoType::Int));

        // String operations
        self.func_types.insert("string_length".into(), (vec![MonoType::Str], MonoType::Int));
        self.func_types.insert("concat".into(), (vec![MonoType::Str, MonoType::Str], MonoType::DynStr));
        self.func_types.insert("substring".into(), (vec![MonoType::Str, MonoType::Int, MonoType::Int], MonoType::DynStr));
        self.func_types.insert("int_to_string".into(), (vec![MonoType::Int], MonoType::DynStr));
        self.func_types.insert("float_to_string".into(), (vec![MonoType::Float], MonoType::DynStr));
        self.func_types.insert("string_to_int".into(), (vec![MonoType::Str], MonoType::Int));
        self.func_types.insert("ep_int_to_str".into(), (vec![MonoType::Int], MonoType::DynStr));

        // Math
        self.func_types.insert("int_to_float".into(), (vec![MonoType::Int], MonoType::Float));
        self.func_types.insert("float_to_int".into(), (vec![MonoType::Float], MonoType::Int));

        // I/O
        self.func_types.insert("read_line".into(), (vec![], MonoType::DynStr));
        self.func_types.insert("read_int".into(), (vec![], MonoType::Int));
        self.func_types.insert("read_float".into(), (vec![], MonoType::Float));
        self.func_types.insert("read_key".into(), (vec![], MonoType::Int));
        self.func_types.insert("terminal_columns".into(), (vec![], MonoType::Int));
        self.func_types.insert("terminal_rows".into(), (vec![], MonoType::Int));
        self.func_types.insert("ep_realpath".into(), (vec![MonoType::Str], MonoType::DynStr));
        self.func_types.insert("ep_len".into(), (vec![MonoType::Any], MonoType::Int));
        let v_last = self.fresh_var();
        self.func_types.insert("ep_list_last".into(), (vec![MonoType::List(Box::new(v_last))], MonoType::Any));
        self.func_types.insert("ep_join_text".into(), (vec![MonoType::Any, MonoType::Any], MonoType::DynStr));

        // Concurrency
        self.func_types.insert("create_channel".into(), (vec![], MonoType::Int));
        self.func_types.insert("send_channel".into(), (vec![MonoType::Int, MonoType::Any], MonoType::Unit));
        self.func_types.insert("recv_channel".into(), (vec![MonoType::Int], MonoType::Any));

        // List operations (continued)
        let v9 = self.fresh_var();
        self.func_types.insert("pop_list".into(), (vec![MonoType::List(Box::new(v9))], MonoType::Any));

        // Map operations
        let v10 = self.fresh_var();
        self.func_types.insert("create_map".into(), (vec![], v10));
        self.func_types.insert("map_insert".into(), (vec![MonoType::Int, MonoType::Any, MonoType::Any], MonoType::Int));
        self.func_types.insert("map_set_str".into(), (vec![MonoType::Int, MonoType::Str, MonoType::Any], MonoType::Int));
        self.func_types.insert("map_get_val".into(), (vec![MonoType::Int, MonoType::Any], MonoType::Any));
        self.func_types.insert("map_get_str".into(), (vec![MonoType::Int, MonoType::Str], MonoType::Any));
        let v11 = self.fresh_var();
        self.func_types.insert("map_keys".into(), (vec![MonoType::Int], MonoType::List(Box::new(v11))));
        self.func_types.insert("map_has_key".into(), (vec![MonoType::Int, MonoType::Any], MonoType::Int));

        // String operations (continued)
        self.func_types.insert("string_upper".into(), (vec![MonoType::Str], MonoType::DynStr));
        self.func_types.insert("string_lower".into(), (vec![MonoType::Str], MonoType::DynStr));
        self.func_types.insert("string_trim".into(), (vec![MonoType::Str], MonoType::DynStr));
        let v_split = self.fresh_var();
        self.func_types.insert("string_split".into(), (vec![MonoType::Str, MonoType::Str], MonoType::List(Box::new(v_split))));
        self.func_types.insert("string_to_list".into(), (vec![MonoType::Str], MonoType::List(Box::new(MonoType::Int))));
        self.func_types.insert("char_at".into(), (vec![MonoType::Str, MonoType::Int], MonoType::Int));
        self.func_types.insert("char_from_code".into(), (vec![MonoType::Int], MonoType::DynStr));
        self.func_types.insert("utf8_length".into(), (vec![MonoType::Str], MonoType::Int));
        self.func_types.insert("byte_length".into(), (vec![MonoType::Str], MonoType::Int));
        self.func_types.insert("utf8_substring".into(), (vec![MonoType::Str, MonoType::Int, MonoType::Int], MonoType::DynStr));
        self.func_types.insert("utf8_char_at".into(), (vec![MonoType::Str, MonoType::Int], MonoType::DynStr));
        self.func_types.insert("utf8_codepoint_at".into(), (vec![MonoType::Str, MonoType::Int], MonoType::Int));
        self.func_types.insert("utf8_from_codepoint".into(), (vec![MonoType::Int], MonoType::DynStr));
        self.func_types.insert("string_contains".into(), (vec![MonoType::Str, MonoType::Str], MonoType::Int));
        self.func_types.insert("string_index_of".into(), (vec![MonoType::Str, MonoType::Str], MonoType::Int));
        self.func_types.insert("string_replace".into(), (vec![MonoType::Str, MonoType::Str, MonoType::Str], MonoType::DynStr));

        // File I/O
        self.func_types.insert("file_read".into(), (vec![MonoType::Str], MonoType::DynStr));
        self.func_types.insert("file_write".into(), (vec![MonoType::Str, MonoType::Str], MonoType::Int));
        self.func_types.insert("file_append".into(), (vec![MonoType::Str, MonoType::Str], MonoType::Int));
        self.func_types.insert("file_exists".into(), (vec![MonoType::Str], MonoType::Int));

        // Math / random
        self.func_types.insert("ep_abs".into(), (vec![MonoType::Int], MonoType::Int));
        self.func_types.insert("ep_random_int".into(), (vec![MonoType::Int, MonoType::Int], MonoType::Int));
        self.func_types.insert("ep_time_ms".into(), (vec![], MonoType::Int));
        self.func_types.insert("ep_sleep_ms".into(), (vec![MonoType::Int], MonoType::Unit));
        self.func_types.insert("ep_system".into(), (vec![MonoType::Str], MonoType::Int));
        self.func_types.insert("ep_play_sound".into(), (vec![MonoType::Str], MonoType::Int));

        // Dynamic library loading (FFI)
        self.func_types.insert("ep_dlopen".into(), (vec![MonoType::Str], MonoType::Int));
        self.func_types.insert("ep_dlsym".into(), (vec![MonoType::Int, MonoType::Str], MonoType::Int));
        self.func_types.insert("ep_dlclose".into(), (vec![MonoType::Int], MonoType::Int));
        self.func_types.insert("ep_dlcall0".into(), (vec![MonoType::Int], MonoType::Int));
        self.func_types.insert("ep_dlcall1".into(), (vec![MonoType::Int, MonoType::Int], MonoType::Int));
        self.func_types.insert("ep_dlcall2".into(), (vec![MonoType::Int, MonoType::Int, MonoType::Int], MonoType::Int));
        self.func_types.insert("ep_dlcall3".into(), (vec![MonoType::Int, MonoType::Int, MonoType::Int, MonoType::Int], MonoType::Int));
        self.func_types.insert("ep_dlcall4".into(), (vec![MonoType::Int, MonoType::Int, MonoType::Int, MonoType::Int, MonoType::Int], MonoType::Int));
        self.func_types.insert("ep_dlcall5".into(), (vec![MonoType::Int, MonoType::Int, MonoType::Int, MonoType::Int, MonoType::Int, MonoType::Int], MonoType::Int));
        self.func_types.insert("ep_dlcall6".into(), (vec![MonoType::Int, MonoType::Int, MonoType::Int, MonoType::Int, MonoType::Int, MonoType::Int, MonoType::Int], MonoType::Int));
        self.func_types.insert("ep_dlcall7".into(), (vec![MonoType::Int, MonoType::Int, MonoType::Int, MonoType::Int, MonoType::Int, MonoType::Int, MonoType::Int, MonoType::Int], MonoType::Int));
        self.func_types.insert("ep_dlcall8".into(), (vec![MonoType::Int, MonoType::Int, MonoType::Int, MonoType::Int, MonoType::Int, MonoType::Int, MonoType::Int, MonoType::Int, MonoType::Int], MonoType::Int));
        self.func_types.insert("ep_dlcall9".into(), (vec![MonoType::Int, MonoType::Int, MonoType::Int, MonoType::Int, MonoType::Int, MonoType::Int, MonoType::Int, MonoType::Int, MonoType::Int, MonoType::Int], MonoType::Int));
        self.func_types.insert("ep_dlcall10".into(), (vec![MonoType::Int, MonoType::Int, MonoType::Int, MonoType::Int, MonoType::Int, MonoType::Int, MonoType::Int, MonoType::Int, MonoType::Int, MonoType::Int, MonoType::Int], MonoType::Int));

        // Float FFI: ep_dlcall_f* — call C functions that take/return doubles
        self.func_types.insert("ep_dlcall_f0".into(), (vec![MonoType::Int], MonoType::Float));
        self.func_types.insert("ep_dlcall_f1".into(), (vec![MonoType::Int, MonoType::Float], MonoType::Float));
        self.func_types.insert("ep_dlcall_f2".into(), (vec![MonoType::Int, MonoType::Float, MonoType::Float], MonoType::Float));
        self.func_types.insert("ep_dlcall_f3".into(), (vec![MonoType::Int, MonoType::Float, MonoType::Float, MonoType::Float], MonoType::Float));
        self.func_types.insert("ep_dlcall_f4".into(), (vec![MonoType::Int, MonoType::Float, MonoType::Float, MonoType::Float, MonoType::Float], MonoType::Float));
        self.func_types.insert("ep_dlcall_f5".into(), (vec![MonoType::Int, MonoType::Float, MonoType::Float, MonoType::Float, MonoType::Float, MonoType::Float], MonoType::Float));
        self.func_types.insert("ep_dlcall_f6".into(), (vec![MonoType::Int, MonoType::Float, MonoType::Float, MonoType::Float, MonoType::Float, MonoType::Float, MonoType::Float], MonoType::Float));

        // Float FFI: ep_dlcall_fd* — call C functions that take doubles but return int
        self.func_types.insert("ep_dlcall_fd1".into(), (vec![MonoType::Int, MonoType::Float], MonoType::Int));
        self.func_types.insert("ep_dlcall_fd2".into(), (vec![MonoType::Int, MonoType::Float, MonoType::Float], MonoType::Int));
        self.func_types.insert("ep_dlcall_fd3".into(), (vec![MonoType::Int, MonoType::Float, MonoType::Float, MonoType::Float], MonoType::Int));

        // Float/bits conversion utilities
        self.func_types.insert("ep_double_to_bits".into(), (vec![MonoType::Float], MonoType::Int));
        self.func_types.insert("ep_bits_to_double".into(), (vec![MonoType::Int], MonoType::Float));
        self.func_types.insert("display".into(), (vec![MonoType::Int], MonoType::Unit));
        self.func_types.insert("display_string".into(), (vec![MonoType::Str], MonoType::Unit));
        self.func_types.insert("screen_write".into(), (vec![MonoType::Str], MonoType::Int));
        self.func_types.insert("ep_auto_to_string".into(), (vec![MonoType::Any], MonoType::DynStr));
        self.func_types.insert("ep_float_to_string".into(), (vec![MonoType::Any], MonoType::DynStr));

        // Memory management
        let v12 = self.fresh_var();
        self.func_types.insert("free_list".into(), (vec![MonoType::List(Box::new(v12))], MonoType::Unit));
        self.func_types.insert("free_map".into(), (vec![MonoType::Int], MonoType::Unit));
        self.func_types.insert("free_deque".into(), (vec![MonoType::Int], MonoType::Unit));
        self.func_types.insert("ep_gc_get_minor_count".into(), (vec![], MonoType::Int));
        self.func_types.insert("ep_nogc_live_count".into(), (vec![], MonoType::Int));
        self.func_types.insert("ep_gc_get_major_count".into(), (vec![], MonoType::Int));
        self.func_types.insert("ep_gc_get_nursery_count".into(), (vec![], MonoType::Int));

        // Map operations (continued)
        self.func_types.insert("map_size".into(), (vec![MonoType::Int], MonoType::Int));
        let vmc = self.fresh_var();
        self.func_types.insert("map_contains".into(), (vec![MonoType::Int, vmc], MonoType::Int));
        let vmd = self.fresh_var();
        self.func_types.insert("map_delete".into(), (vec![MonoType::Int, vmd], MonoType::Unit));
        let v13 = self.fresh_var();
        self.func_types.insert("map_values".into(), (vec![MonoType::Int], MonoType::List(Box::new(v13))));

        // Deque operations
        self.func_types.insert("create_deque".into(), (vec![], MonoType::Int));
        self.func_types.insert("deque_push_front".into(), (vec![MonoType::Int, MonoType::Int], MonoType::Unit));
        self.func_types.insert("deque_push_back".into(), (vec![MonoType::Int, MonoType::Int], MonoType::Unit));
        self.func_types.insert("deque_pop_front".into(), (vec![MonoType::Int], MonoType::Int));
        self.func_types.insert("deque_pop_back".into(), (vec![MonoType::Int], MonoType::Int));
        self.func_types.insert("deque_length".into(), (vec![MonoType::Int], MonoType::Int));

        self.func_types.insert("channel_has_data".into(), (vec![MonoType::Int], MonoType::Int));
        self.func_types.insert("channel_try_recv".into(), (vec![MonoType::Int], MonoType::Int));
        let v_cs = self.fresh_var();
        self.func_types.insert("channel_select".into(), (vec![MonoType::List(Box::new(v_cs)), MonoType::Int], MonoType::Int));

        // Structured Concurrency
        self.func_types.insert("create_task_group".into(), (vec![], MonoType::Int));
        let v_fut = self.fresh_var();
        self.func_types.insert("add_task_group".into(), (vec![MonoType::Int, v_fut], MonoType::Unit));
        let v_tg = self.fresh_var();
        self.func_types.insert("wait_task_group".into(), (vec![MonoType::Int], MonoType::List(Box::new(v_tg))));
        let v_timeout_fut = self.fresh_var();
        self.func_types.insert("async_timeout".into(), (vec![MonoType::Int, v_timeout_fut], MonoType::Int));
        let v_cancel_fut = self.fresh_var();
        self.func_types.insert("cancel_task".into(), (vec![v_cancel_fut], MonoType::Unit));
        self.func_types.insert("sleep_ms".into(), (vec![MonoType::Int], MonoType::Future(Box::new(MonoType::Int))));
        // async_wait_readable(fd) -> Future<Int>: suspends until the socket fd is
        // readable, so I/O-bound async tasks (e.g. agents awaiting an LLM response)
        // yield the single event-loop thread to each other instead of blocking.
        self.func_types.insert("async_wait_readable".into(), (vec![MonoType::Int], MonoType::Future(Box::new(MonoType::Int))));

        // File system
        self.func_types.insert("read_file_content".into(), (vec![MonoType::Str], MonoType::DynStr));
        self.func_types.insert("write_file_content".into(), (vec![MonoType::Str, MonoType::Str], MonoType::Int));
        self.func_types.insert("run_command".into(), (vec![MonoType::Str], MonoType::DynStr));
        self.func_types.insert("fs_exists".into(), (vec![MonoType::Str], MonoType::Int));
        self.func_types.insert("fs_is_file".into(), (vec![MonoType::Str], MonoType::Int));
        self.func_types.insert("fs_is_dir".into(), (vec![MonoType::Str], MonoType::Int));
        self.func_types.insert("fs_get_size".into(), (vec![MonoType::Str], MonoType::Int));
        self.func_types.insert("fs_copy_file".into(), (vec![MonoType::Str, MonoType::Str], MonoType::Int));
        self.func_types.insert("fs_move_file".into(), (vec![MonoType::Str, MonoType::Str], MonoType::Int));
        self.func_types.insert("fs_delete_file".into(), (vec![MonoType::Str], MonoType::Int));
        let v14 = self.fresh_var();
        self.func_types.insert("fs_scan_dir".into(), (vec![MonoType::Str], MonoType::List(Box::new(v14))));

        // String utilities (continued)
        self.func_types.insert("get_character".into(), (vec![MonoType::Str, MonoType::Int], MonoType::Int));
        self.func_types.insert("string_from_list".into(), (vec![MonoType::List(Box::new(MonoType::Int))], MonoType::DynStr));
        let v_gldp = self.fresh_var();
        self.func_types.insert("get_list_data_ptr".into(), (vec![MonoType::List(Box::new(v_gldp))], MonoType::Int));

        // CLI arguments
        self.func_types.insert("get_argument".into(), (vec![MonoType::Int], MonoType::DynStr));
        self.func_types.insert("get_argument_count".into(), (vec![], MonoType::Int));

        // Networking
        self.func_types.insert("ep_net_connect".into(), (vec![MonoType::Str, MonoType::Int], MonoType::Int));
        self.func_types.insert("ep_net_listen".into(), (vec![MonoType::Int], MonoType::Int));
        self.func_types.insert("ep_net_accept".into(), (vec![MonoType::Int], MonoType::Int));
        self.func_types.insert("ep_net_send".into(), (vec![MonoType::Int, MonoType::Str], MonoType::Int));
        self.func_types.insert("ep_net_send_raw".into(), (vec![MonoType::Int, MonoType::Int, MonoType::Int], MonoType::Int));
        self.func_types.insert("ep_net_recv".into(), (vec![MonoType::Int, MonoType::Int], MonoType::DynStr));
        self.func_types.insert("ep_net_recv_deadline".into(), (vec![MonoType::Int, MonoType::Int, MonoType::Int], MonoType::DynStr));
        self.func_types.insert("ep_net_recv_bytes".into(), (vec![MonoType::Int, MonoType::Int], MonoType::DynStr));
        self.func_types.insert("ep_net_close".into(), (vec![MonoType::Int], MonoType::Int));

        // HTTP & Confined Static Server & Process/Builder Helpers
        self.func_types.insert("ep_http_request".into(), (vec![MonoType::Str, MonoType::Str, MonoType::Str, MonoType::Str], MonoType::DynStr));
        self.func_types.insert("ep_http_try_acquire_worker".into(), (vec![], MonoType::Int));
        self.func_types.insert("ep_http_release_worker".into(), (vec![], MonoType::Int));
        self.func_types.insert("ep_http_reserve_bytes".into(), (vec![MonoType::Int], MonoType::Int));
        self.func_types.insert("ep_http_release_bytes".into(), (vec![MonoType::Int], MonoType::Int));
        self.func_types.insert("ep_http_try_enqueue".into(), (vec![MonoType::Any, MonoType::Any, MonoType::Int], MonoType::Int));
        self.func_types.insert("ep_monotonic_ms".into(), (vec![], MonoType::Int));
        self.func_types.insert("ep_osascript_notify".into(), (vec![MonoType::Str, MonoType::Str], MonoType::Int));
        self.func_types.insert("ep_sb_free".into(), (vec![MonoType::Int], MonoType::Int));
        self.func_types.insert("ep_static_open_root".into(), (vec![MonoType::Str], MonoType::Int));
        self.func_types.insert("ep_static_close_root".into(), (vec![MonoType::Int], MonoType::Int));
        self.func_types.insert("ep_static_is_dir".into(), (vec![MonoType::Int, MonoType::Str], MonoType::Int));
        self.func_types.insert("ep_static_read_file".into(), (vec![MonoType::Int, MonoType::Str], MonoType::Any));
        self.func_types.insert("ep_log_escape".into(), (vec![MonoType::Str], MonoType::DynStr));

        // Crypto
        self.func_types.insert("ep_md5".into(), (vec![MonoType::Str], MonoType::DynStr));
        self.func_types.insert("ep_sha256".into(), (vec![MonoType::Str], MonoType::DynStr));
        self.func_types.insert("ep_sha1".into(), (vec![MonoType::Str], MonoType::DynStr));

        // JSON
        self.func_types.insert("json_get_string".into(), (vec![MonoType::Str, MonoType::Str], MonoType::DynStr));
        self.func_types.insert("json_get_int".into(), (vec![MonoType::Str, MonoType::Str], MonoType::Int));
        self.func_types.insert("json_get_bool".into(), (vec![MonoType::Str, MonoType::Str], MonoType::Int));

        // SQLite
        self.func_types.insert("sqlite_get_callback_ptr".into(), (vec![MonoType::Int], MonoType::Int));
        self.func_types.insert("ep_sqlite3_open".into(), (vec![MonoType::Str, MonoType::Int], MonoType::Int));
        self.func_types.insert("ep_sqlite3_close".into(), (vec![MonoType::Int], MonoType::Int));
        self.func_types.insert("ep_sqlite3_exec".into(), (vec![MonoType::Int, MonoType::Str, MonoType::Int, MonoType::Int, MonoType::Int], MonoType::Int));

        // Time (additional)
        self.func_types.insert("ep_time_now_ms".into(), (vec![], MonoType::Int));
        self.func_types.insert("ep_time_now_sec".into(), (vec![], MonoType::Int));
        self.func_types.insert("ep_time_year".into(), (vec![MonoType::Int], MonoType::Int));
        self.func_types.insert("ep_time_month".into(), (vec![MonoType::Int], MonoType::Int));
        self.func_types.insert("ep_time_day".into(), (vec![MonoType::Int], MonoType::Int));

        // Platform
        self.func_types.insert("ep_os_name".into(), (vec![], MonoType::Str));

        // FFI pointer/byte builtins
        self.func_types.insert("str_to_ptr".into(), (vec![MonoType::Str], MonoType::Int));
        self.func_types.insert("ptr_to_str".into(), (vec![MonoType::Int], MonoType::DynStr));
        self.func_types.insert("peek_byte".into(), (vec![MonoType::Int, MonoType::Int], MonoType::Int));
        self.func_types.insert("poke_byte".into(), (vec![MonoType::Int, MonoType::Int, MonoType::Int], MonoType::Int));
        self.func_types.insert("alloc_bytes".into(), (vec![MonoType::Int], MonoType::Int));
        self.func_types.insert("free_bytes".into(), (vec![MonoType::Int], MonoType::Int));
        let v_ltb = self.fresh_var();
        self.func_types.insert("list_to_bytes".into(), (vec![MonoType::List(Box::new(v_ltb))], MonoType::Int));
        let v_btl = self.fresh_var();
        self.func_types.insert("bytes_to_list".into(), (vec![MonoType::Int, MonoType::Int], MonoType::List(Box::new(v_btl))));
    }

    // ──────────────────────────────────────────
    // Phase 2: Type check each function body
    // ──────────────────────────────────────────

    pub fn check_program(&mut self, program: &Program) {
        self.register_declarations(program);

        // Register top-level `set` globals into the base scope so they are
        // visible inside every function body (they outlive any function scope).
        for stmt in &program.top_level_constants {
            self.check_stmt(stmt);
        }

        for func in &program.functions {
            self.check_function(func);
        }

        for md in &program.method_defs {
            self.check_method(md);
        }

        // Check trait implementations match their trait definitions
        self.check_trait_impls(program);

        // Check trait impl method bodies
        for ti in &program.trait_impls {
            for func in &ti.methods {
                self.push_scope();
                // Bind self
                if self.enum_defs.contains_key(&ti.for_type) {
                    self.define("self".into(), MonoType::Enum(ti.for_type.clone(), vec![]));
                } else {
                    self.define("self".into(), MonoType::Struct(ti.for_type.clone(), vec![]));
                }
                // Bind parameters
                if let Some((param_types, _)) = self.method_types.get(&(ti.for_type.clone(), func.name.clone())).cloned() {
                    for (i, (name, _, _)) in func.params.iter().enumerate() {
                        if i < param_types.len() {
                            self.define(name.clone(), param_types[i].clone());
                        }
                    }
                }
                let saved_assoc = std::mem::take(&mut self.active_assoc_types);
                for (aname, aty) in &ti.associated_types {
                    let mono = self.annotation_to_mono(aty);
                    self.active_assoc_types.insert(aname.clone(), mono);
                }
                let saved_ret = self.current_return_type.take();
                self.current_return_type = func.return_type.as_ref().map(|ann| self.annotation_to_mono(ann));
                for stmt in &func.body {
                    self.check_stmt(stmt);
                }
                self.current_return_type = saved_ret;
                self.active_assoc_types = saved_assoc;
                self.pop_scope();
            }
        }
    }

    /// Verify that trait implementations provide all required methods with correct signatures
    fn check_trait_impls(&mut self, program: &Program) {
        for ti in &program.trait_impls {
            // Check the trait exists
            let trait_methods = match self.trait_defs.get(&ti.trait_name).cloned() {
                Some(methods) => methods,
                None => {
                    self.error(
                        format!("Trait '{}' is not defined", ti.trait_name),
                        Span::default(),
                    );
                    continue;
                }
            };

            // Check the target type exists
            let type_exists = self.struct_defs.contains_key(&ti.for_type)
                || self.enum_defs.contains_key(&ti.for_type);
            if !type_exists {
                self.error(
                    format!("Type '{}' is not defined (implementing trait '{}')",
                        ti.for_type, ti.trait_name),
                    Span::default(),
                );
                continue;
            }

            // Check associated types declared by the trait are all bound in the impl
            let mut assoc_map: HashMap<String, MonoType> = HashMap::new();
            for (aname, aty) in &ti.associated_types {
                assoc_map.insert(aname.clone(), self.annotation_to_mono(aty));
            }
            if let Some(req_assocs) = self.trait_assoc_types.get(&ti.trait_name).cloned() {
                for req_a in &req_assocs {
                    if !assoc_map.contains_key(req_a) {
                        self.error(
                            format!("Trait '{}' requires associated type '{}' but it is not specified for '{}'",
                                ti.trait_name, req_a, ti.for_type),
                            Span::default(),
                        );
                    }
                }
            }

            // Check each required method is implemented
            let impl_method_names: Vec<&str> = ti.methods.iter()
                .map(|f| f.name.as_str())
                .collect();

            for (method_name, expected_params_raw, expected_ret_raw) in &trait_methods {
                let expected_params: Vec<MonoType> = expected_params_raw
                    .iter()
                    .map(|p| self.substitute_type_params(p, &assoc_map))
                    .collect();
                let _expected_ret = self.substitute_type_params(expected_ret_raw, &assoc_map);
                if !impl_method_names.contains(&method_name.as_str()) {
                    self.error(
                        format!("Trait '{}' requires method '{}' but it is not implemented for '{}'",
                            ti.trait_name, method_name, ti.for_type),
                        Span::default(),
                    );
                    continue;
                }

                // Check parameter count and annotated signature compatibility
                if let Some(func) = ti.methods.iter().find(|f| f.name == *method_name) {
                    if func.params.len() != expected_params.len() {
                        self.error(
                            format!("Method '{}' in trait '{}' expects {} parameters but implementation for '{}' has {}",
                                method_name, ti.trait_name, expected_params.len(),
                                ti.for_type, func.params.len()),
                            Span::default(),
                        );
                    } else if let Some((impl_params, impl_ret)) = self.method_types.get(&(ti.for_type.clone(), method_name.clone())).cloned() {
                        for (idx, (exp_p, imp_p)) in expected_params.iter().zip(impl_params.iter()).enumerate() {
                            if !matches!(exp_p, MonoType::Var(_) | MonoType::Any)
                                && !matches!(imp_p, MonoType::Var(_) | MonoType::Any)
                                && unify(&mut self.subst, exp_p, imp_p, Span::default()).is_err()
                            {
                                self.error(
                                    format!("Method '{}' in trait '{}' parameter {}: expected {}, found {}",
                                        method_name, ti.trait_name, idx + 1,
                                        self.subst.apply(exp_p).display_name(),
                                        self.subst.apply(imp_p).display_name()),
                                    Span::default(),
                                );
                            }
                        }
                        if !matches!(_expected_ret, MonoType::Unit | MonoType::Var(_) | MonoType::Any)
                            && !matches!(impl_ret, MonoType::Var(_) | MonoType::Any)
                            && unify(&mut self.subst, &_expected_ret, &impl_ret, Span::default()).is_err()
                        {
                            self.error(
                                format!("Method '{}' in trait '{}' return type: expected {}, found {}",
                                    method_name, ti.trait_name,
                                    self.subst.apply(&_expected_ret).display_name(),
                                    self.subst.apply(&impl_ret).display_name()),
                                Span::default(),
                            );
                        }
                    }
                }
            }
        }
    }

    fn collect_contract_summaries(stmts: &[Stmt]) -> Vec<String> {
        let mut out = Vec::new();
        for s in stmts {
            match &s.node {
                StmtNode::Requires(e) => out.push(format!("requires {}", Self::brief_expr(e))),
                StmtNode::Ensures(e) => out.push(format!("ensures {}", Self::brief_expr(e))),
                StmtNode::Invariant(e) => out.push(format!("invariant {}", Self::brief_expr(e))),
                StmtNode::Decreases(e) => out.push(format!("decreases {}", Self::brief_expr(e))),
                _ => {}
            }
        }
        out
    }

    fn brief_expr(expr: &Expr) -> String {
        match &expr.node {
            ExprNode::Integer(n) => n.to_string(),
            ExprNode::FloatLiteral(f) => format!("{}", f),
            ExprNode::BoolLiteral(b) => b.to_string(),
            ExprNode::StringLiteral(s) => format!("{:?}", s),
            ExprNode::Identifier(n) => n.clone(),
            ExprNode::Binary(l, op, r) => {
                let s = match op { Op::Add => "+", Op::Sub => "-", Op::Mul => "*", Op::Div => "/", Op::Mod => "%" };
                format!("({} {} {})", Self::brief_expr(l), s, Self::brief_expr(r))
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
                format!("{} {} {}", Self::brief_expr(l), s, Self::brief_expr(r))
            }
            ExprNode::Logical(l, op, r) => {
                let s = match op { LogicalOp::And => "and", LogicalOp::Or => "or" };
                format!("({} {} {})", Self::brief_expr(l), s, Self::brief_expr(r))
            }
            ExprNode::Call(f, args) => {
                let a: Vec<String> = args.iter().map(Self::brief_expr).collect();
                format!("{}({})", f, a.join(", "))
            }
            ExprNode::FieldAccess(o, f) => format!("{}.{}", Self::brief_expr(o), f),
            ExprNode::Old(inner) => format!("old({})", Self::brief_expr(inner)),
            ExprNode::UnaryNot(inner) => format!("not {}", Self::brief_expr(inner)),
            ExprNode::UnaryNeg(inner) => format!("-{}", Self::brief_expr(inner)),
            ExprNode::Hole(Some(h)) => format!("todo({:?})", h),
            ExprNode::Hole(None) => "?".to_string(),
            ExprNode::ForAll { var, domain, body } => match domain {
                crate::ast::QuantDomain::Range(lo, hi) => {
                    format!("forall {} in {}..{}: {}", var, Self::brief_expr(lo), Self::brief_expr(hi), Self::brief_expr(body))
                }
                crate::ast::QuantDomain::List(xs) => {
                    format!("forall {} in {}: {}", var, Self::brief_expr(xs), Self::brief_expr(body))
                }
            },
            ExprNode::Exists { var, domain, body } => match domain {
                crate::ast::QuantDomain::Range(lo, hi) => {
                    format!("exists {} in {}..{}: {}", var, Self::brief_expr(lo), Self::brief_expr(hi), Self::brief_expr(body))
                }
                crate::ast::QuantDomain::List(xs) => {
                    format!("exists {} in {}: {}", var, Self::brief_expr(xs), Self::brief_expr(body))
                }
            },
            _ => "<expr>".to_string(),
        }
    }

    fn flush_pending_holes(&mut self) {
        let pending = std::mem::take(&mut self.pending_holes);
        for ph in pending {
            let resolved = self.subst.apply(&ph.expected_var);
            let expected_str = match resolved {
                MonoType::Var(_) => "Any (unconstrained)".to_string(),
                other => other.display_name(),
            };
            let mut locals_resolved: Vec<(String, String)> = ph
                .locals
                .into_iter()
                .filter(|(k, _)| !k.starts_with("_ep_"))
                .map(|(k, t)| (k, self.subst.apply(&t).display_name()))
                .collect();
            locals_resolved.sort_by(|a, b| a.0.cmp(&b.0));
            self.holes.push(HoleInfo {
                span: ph.span,
                hint: ph.hint,
                fn_name: ph.fn_name,
                expected_type: expected_str,
                locals: locals_resolved,
                contracts: ph.contracts,
            });
        }
    }

    fn check_function(&mut self, func: &Function) {
        self.push_scope();
        let saved_tps = std::mem::replace(&mut self.active_type_params, func.type_params.clone());
        let saved_fn_name = std::mem::replace(&mut self.current_fn_name, func.name.clone());
        let saved_contracts = std::mem::replace(&mut self.current_fn_contracts, Self::collect_contract_summaries(&func.body));

        // Bind parameters
        if let Some((param_types, _)) = self.func_types.get(&func.name).cloned() {
            for (i, (name, _, _)) in func.params.iter().enumerate() {
                if i < param_types.len() {
                    self.define(name.clone(), param_types[i].clone());
                }
            }
        }

        // Enforce the declared return type only when one is written explicitly.
        let saved_ret = self.current_return_type.take();
        self.current_return_type = func.return_type.as_ref().map(|ann| self.annotation_to_mono(ann));
        let saved_collected = std::mem::take(&mut self.collected_return_types);

        // Check body
        for stmt in &func.body {
            self.check_stmt(stmt);
        }

        // HM Let-Polymorphism generalization:
        // When an unannotated function (e.g. `define id with x: return x`) has consistent
        // return types, update its registered scheme to the resolved param/return types
        // while keeping free type variables generalized for fresh instantiation per call site!
        let ret_samples = std::mem::replace(&mut self.collected_return_types, saved_collected);
        if func.return_type.is_none() && !ret_samples.is_empty() {
            if let Some((orig_params, _orig_ret)) = self.func_types.get(&func.name).cloned() {
                let first_r = self.subst.apply(&ret_samples[0]);
                let mut probe = self.subst.clone();
                let mut all_agree = true;
                for r in ret_samples.iter().skip(1) {
                    if unify(&mut probe, &first_r, r, Span::default()).is_err() {
                        all_agree = false;
                        break;
                    }
                }
                if all_agree {
                    let resolved_params: Vec<MonoType> = orig_params
                        .iter()
                        .zip(func.params.iter())
                        .map(|(p, (_, _, ann))| {
                            let rp = probe.apply(p);
                            // On unannotated legacy functions (e.g. `epc.ep` passing `create_list() + 0`),
                            // don't reject opaque Int list handles when the parameter had no `: List` annotation
                            // unless the return type directly shares this parameter's type variable.
                            if ann.is_none() && matches!(rp, MonoType::List(_)) {
                                self.fresh_var()
                            } else {
                                rp
                            }
                        })
                        .collect();
                    let resolved_ret = probe.apply(&first_r);
                    self.func_types.insert(func.name.clone(), (resolved_params, resolved_ret));
                }
            }
        }

        self.flush_pending_holes();
        self.current_return_type = saved_ret;
        self.current_fn_name = saved_fn_name;
        self.current_fn_contracts = saved_contracts;
        self.active_type_params = saved_tps;
        self.pop_scope();
    }

    fn check_method(&mut self, md: &MethodDef) {
        self.push_scope();
        let saved_fn_name = std::mem::replace(&mut self.current_fn_name, format!("{}.{}", md.struct_name, md.name));
        let saved_contracts = std::mem::replace(&mut self.current_fn_contracts, Self::collect_contract_summaries(&md.body));

        // Bind `self` parameter
        // Type self correctly based on whether the target is an enum or struct
        if self.enum_defs.contains_key(&md.struct_name) {
            self.define("self".into(), MonoType::Enum(md.struct_name.clone(), vec![]));
        } else {
            self.define("self".into(), MonoType::Struct(md.struct_name.clone(), vec![]));
        }

        // Bind parameters
        if let Some((param_types, _)) = self.method_types.get(&(md.struct_name.clone(), md.name.clone())).cloned() {
            for (i, (name, _, _)) in md.params.iter().enumerate() {
                if i < param_types.len() {
                    self.define(name.clone(), param_types[i].clone());
                }
            }
        }

        let saved_ret = self.current_return_type.take();
        self.current_return_type = md.return_type.as_ref().map(|ann| self.annotation_to_mono(ann));

        for stmt in &md.body {
            self.check_stmt(stmt);
        }

        self.flush_pending_holes();
        self.current_return_type = saved_ret;
        self.current_fn_name = saved_fn_name;
        self.current_fn_contracts = saved_contracts;
        self.pop_scope();
    }

    // ──────────────────────────────────────────
    // Statement type checking
    // ──────────────────────────────────────────

    fn check_stmt(&mut self, stmt: &Stmt) {
        match &stmt.node {
            StmtNode::Set(name, expr, type_ann) => {
                let expr_type = self.check_expr(expr);
                
                // Track if this variable is bound to a closure
                if matches!(expr.node, ExprNode::Closure(_, _)) {
                    self.closure_names.insert(name.clone());
                }
                
                if let Some(ann) = type_ann {
                    let declared_type = self.annotation_to_mono(ann);
                    if let Err(e) = self.unify_types(&expr_type, &declared_type, expr.span) {
                        self.error_with_hint(
                            format!("Cannot assign {} to variable '{}' declared as {} ({})",
                                self.subst.apply(&expr_type).display_name(), name, declared_type.display_name(), e.message),
                            stmt.span,
                            format!("The expression has type {} but the variable was declared as {}",
                                self.subst.apply(&expr_type).display_name(),
                                self.subst.apply(&declared_type).display_name()),
                        );
                    }
                    self.define(name.clone(), declared_type);
                } else {
                    self.define(name.clone(), expr_type);
                }
            }

            StmtNode::If(cond, then_body, else_body) => {
                let cond_type = self.check_expr(cond);
                // Condition should be bool-like (Int or Bool)
                let is_bool_like = matches!(
                    self.subst.apply(&cond_type),
                    MonoType::Int | MonoType::Bool | MonoType::Var(_)
                );
                if !is_bool_like {
                    self.error(
                        format!("Condition must be Bool or Int, found {}", 
                            self.subst.apply(&cond_type).display_name()),
                        cond.span,
                    );
                }

                // ErnosPlain is function-scoped: a `set` inside a branch is
                // visible after the block (codegen hoists locals to function
                // scope). So branch bodies do not open a new scope.
                for s in then_body { self.check_stmt(s); }

                if let Some(else_b) = else_body {
                    for s in else_b { self.check_stmt(s); }
                }
            }

            StmtNode::RepeatWhile(cond, body) => {
                let cond_type = self.check_expr(cond);
                let is_bool_like = matches!(
                    self.subst.apply(&cond_type),
                    MonoType::Int | MonoType::Bool | MonoType::Var(_)
                );
                if !is_bool_like {
                    self.error(
                        format!("Loop condition must be Bool or Int, found {}",
                            self.subst.apply(&cond_type).display_name()),
                        cond.span,
                    );
                }

                // Function-scoped: loop-body `set`s persist after the loop.
                for s in body { self.check_stmt(s); }
            }

            StmtNode::Return(expr) => {
                let ret_type = self.check_expr(expr);
                self.collected_return_types.push(ret_type.clone());
                // Enforce the declared return type when the function annotates one.
                if let Some(declared) = self.current_return_type.clone() {
                    let is_null_zero_idiom = matches!(expr.node, ExprNode::Integer(0))
                        && matches!(
                            self.subst.apply(&declared),
                            MonoType::Str | MonoType::DynStr | MonoType::Struct(_, _) | MonoType::Enum(_, _) | MonoType::List(_) | MonoType::TraitObj(_)
                        );
                    if !is_null_zero_idiom && self.unify_types(&ret_type, &declared, stmt.span).is_err() {
                        let found = self.subst.apply(&ret_type);
                        let expected = self.subst.apply(&declared);
                        if !matches!(found, MonoType::Var(_) | MonoType::Any | MonoType::Never)
                            && !matches!(expected, MonoType::Var(_) | MonoType::Any)
                        {
                            self.error_with_hint(
                                format!(
                                    "Return type mismatch: function is declared to return {} but this returns {}",
                                    expected.display_name(), found.display_name()
                                ),
                                stmt.span,
                                format!("Return a {} value, or change the function's declared return type.", expected.display_name()),
                            );
                        } else {
                            self.warnings.push(TypeError::with_hint(
                                format!(
                                    "Return type mismatch: function is declared to return {} but this returns {}",
                                    expected.display_name(), found.display_name()
                                ),
                                stmt.span,
                                format!("Return a {} value, or change the function's declared return type.", expected.display_name()),
                            ));
                        }
                    }
                }
            }

            StmtNode::Display(expr) => {
                let _display_type = self.check_expr(expr);
                // display accepts any type
            }

            StmtNode::Spawn(func_name, args) => {
                let arg_types: Vec<MonoType> = args.iter().map(|a| self.check_expr(a)).collect();
                if let Some((param_types, _)) = self.func_types.get(func_name).cloned() {
                    if arg_types.len() != param_types.len() {
                        self.error(
                            format!("Function '{}' expects {} arguments, got {}", 
                                func_name, param_types.len(), arg_types.len()),
                            stmt.span,
                        );
                    } else {
                        for (i, (arg_t, param_t)) in arg_types.iter().zip(param_types.iter()).enumerate() {
                            if let Err(_) = unify(&mut self.subst, arg_t, param_t, stmt.span) {
                                self.error(
                                    format!("Argument {} of '{}': expected {}, found {}",
                                        i + 1, func_name, param_t.display_name(), arg_t.display_name()),
                                    stmt.span,
                                );
                            }
                        }
                    }
                }
                // Send safety: every argument to spawn must implement Send
                // Borrowed references (Ref) cannot be sent across thread boundaries
                for (i, arg_t) in arg_types.iter().enumerate() {
                    let resolved = self.subst.apply(arg_t);
                    if !resolved.is_send() {
                        self.error_with_hint(
                            format!("[E0036] cannot send {} across threads in spawn '{}' (argument {})",
                                resolved.display_name(), func_name, i + 1),
                            args[i].span,
                            format!("type '{}' does not implement Send — borrowed references cannot cross thread boundaries. \
                                    Consider passing an owned copy instead.", resolved.display_name()),
                        );
                    }
                }
            }

            StmtNode::Send(chan, val) => {
                let _chan_type = self.check_expr(chan);
                let val_type = self.check_expr(val);
                // Send safety: values sent through channels must implement Send
                let resolved_val = self.subst.apply(&val_type);
                if !resolved_val.is_send() {
                    self.error_with_hint(
                        format!("[E0036] cannot send {} through a channel",
                            resolved_val.display_name()),
                        val.span,
                        format!("type '{}' does not implement Send — borrowed references cannot be sent through channels. \
                                Consider sending an owned copy instead.", resolved_val.display_name()),
                    );
                }
            }

            StmtNode::FieldSet(obj, field_name, val) => {
                let obj_type = self.check_expr(obj);
                let val_type = self.check_expr(val);
                
                let resolved = self.subst.apply(&obj_type);
                if let MonoType::Struct(struct_name, _) = &resolved {
                    if let Some(fields) = self.struct_defs.get(struct_name).cloned() {
                        if let Some((_, field_type)) = fields.iter().find(|(n, _)| n == field_name) {
                            if let Err(_) = unify(&mut self.subst, &val_type, field_type, val.span) {
                                self.error(
                                    format!("Cannot assign {} to field '{}' of {}: expected {}",
                                        self.subst.apply(&val_type).display_name(),
                                        field_name, struct_name,
                                        self.subst.apply(field_type).display_name()),
                                    val.span,
                                );
                            }
                        } else {
                            self.error(
                                format!("Struct '{}' has no field '{}'", struct_name, field_name),
                                stmt.span,
                            );
                        }
                    }
                }
            }

            StmtNode::Match(expr, arms) => {
                let match_type = self.check_expr(expr);
                let resolved = self.subst.apply(&match_type);
                
                if let MonoType::Enum(enum_name, enum_args) = &resolved {
                    if let Some(variants) = self.enum_defs.get(enum_name).cloned() {
                        // Exhaustiveness check: only unguarded arms provide unconditional coverage,
                        // and or-patterns (`A\x1fB`) cover each constituent variant.
                        let mut unconditional_variants: Vec<&str> = Vec::new();
                        let mut has_unconditional_wildcard = false;
                        for (vn, _, body) in arms {
                            let is_guarded = matches!(body.first().map(|s| &s.node), Some(StmtNode::MatchGuard(_)));
                            if !is_guarded {
                                for sub in vn.split('\x1f') {
                                    if sub == "_" || sub == "default" {
                                        has_unconditional_wildcard = true;
                                    } else {
                                        unconditional_variants.push(sub);
                                    }
                                }
                            }
                        }

                        if !has_unconditional_wildcard {
                            for (vname, _) in &variants {
                                if !unconditional_variants.contains(&vname.as_str()) {
                                    self.warnings.push(TypeError::with_hint(
                                        format!("Non-exhaustive match: variant '{}' of enum '{}' is not handled",
                                            vname, enum_name),
                                        stmt.span,
                                        format!("Add a case for '{}' or add a default/wildcard arm", vname),
                                    ));
                                }
                            }
                        }

                        // Build type-param substitution for generic enums (e.g. Option<Int> -> {T: Int})
                        let mut enum_tp_map = HashMap::new();
                        if let Some(tps) = self.enum_type_params.get(enum_name).cloned() {
                            for (tp, arg) in tps.iter().zip(enum_args.iter()) {
                                enum_tp_map.insert(tp.clone(), arg.clone());
                            }
                        }

                        for (variant_name, bindings, body) in arms {
                            let sub_pats: Vec<&str> = variant_name.split('\x1f').collect();
                            for sub in &sub_pats {
                                // Validate each constituent variant exists (skip wildcard)
                                if *sub != "_" && *sub != "default" {
                                    if !variants.iter().any(|(vn, _)| vn == sub) {
                                        self.error(
                                            format!("'{}' is not a variant of enum '{}'", sub, enum_name),
                                            stmt.span,
                                        );
                                    }
                                }
                            }
                            // Pattern bindings and arm-body `set`s define into the
                            // function scope (function-scoped language; no block scope).
                            let first_sub = sub_pats.first().copied().unwrap_or(variant_name.as_str());
                            if let Some((_, fields)) = variants.iter().find(|(vn, _)| vn == first_sub) {
                                for (i, binding) in bindings.iter().enumerate() {
                                    if i < fields.len() {
                                        let bound_ty = self.substitute_type_params(&fields[i].1, &enum_tp_map);
                                        self.define(binding.clone(), bound_ty);
                                    }
                                }
                            }
                            for s in body { self.check_stmt(s); }
                        }
                    }
                } else {
                    // String or integer match — just type-check the body of each arm
                    for (_pattern, _bindings, body) in arms {
                        for s in body { self.check_stmt(s); }
                    }
                }
            }

            StmtNode::ForEach(loop_var, iterable, body) => {
                let iter_type = self.check_expr(iterable);
                let resolved = self.subst.apply(&iter_type);
                
                let elem_type = match &resolved {
                    MonoType::List(elem) => (**elem).clone(),
                    _ => {
                        let mut resolved_elem = MonoType::Int;
                        let mut is_iter = false;
                        if let MonoType::Struct(name, _) | MonoType::Enum(name, _) = &resolved {
                            if self.trait_impls.contains(&("Iterator".to_string(), name.clone())) {
                                is_iter = true;
                                if let Some((_, ret_type)) = self.method_types.get(&(name.clone(), "next".to_string())).cloned() {
                                    let resolved_ret = self.subst.apply(&ret_type);
                                    if let MonoType::Enum(enum_name, _) = &resolved_ret {
                                        if let Some(variants) = self.enum_defs.get(enum_name) {
                                            if let Some((_, fields)) = variants.iter().find(|(vn, _)| vn == "Next") {
                                                if let Some((_, field_type)) = fields.first() {
                                                    resolved_elem = field_type.clone();
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                        if !is_iter && resolved != MonoType::Int && resolved != MonoType::Any {
                            self.error(
                                format!("Type '{}' is not iterable (must be a List or implement Iterator trait)", resolved.display_name()),
                                iterable.span,
                            );
                        }
                        resolved_elem
                    }
                };
                
                // Function-scoped: the loop variable and any body `set`s remain
                // defined after the loop (matches codegen's local hoisting).
                self.define(loop_var.clone(), elem_type);
                for s in body { self.check_stmt(s); }
            }

            StmtNode::Break | StmtNode::Continue => {}

            StmtNode::ExprStmt(expr) => {
                let _t = self.check_expr(expr);
            }
            StmtNode::MatchGuard(cond) => {
                let _t = self.check_expr(cond);
            }
            StmtNode::Requires(cond) | StmtNode::Invariant(cond) => {
                let cond_type = self.check_expr(cond);
                let is_bool_like = matches!(
                    self.subst.apply(&cond_type),
                    MonoType::Int | MonoType::Bool | MonoType::Var(_) | MonoType::Any
                );
                if !is_bool_like {
                    self.error(
                        format!(
                            "Contract condition must be Bool or Int, found {}",
                            self.subst.apply(&cond_type).display_name()
                        ),
                        cond.span,
                    );
                }
            }
            StmtNode::Ensures(cond) => {
                self.push_scope();
                let ret_ty = self
                    .current_return_type
                    .clone()
                    .unwrap_or_else(|| self.fresh_var());
                self.define("result".to_string(), ret_ty);
                let cond_type = self.check_expr(cond);
                let is_bool_like = matches!(
                    self.subst.apply(&cond_type),
                    MonoType::Int | MonoType::Bool | MonoType::Var(_) | MonoType::Any
                );
                if !is_bool_like {
                    self.error(
                        format!(
                            "Postcondition must be Bool or Int, found {}",
                            self.subst.apply(&cond_type).display_name()
                        ),
                        cond.span,
                    );
                }
                self.pop_scope();
            }
            StmtNode::Decreases(expr) => {
                let t = self.check_expr(expr);
                let applied = self.subst.apply(&t);
                if !matches!(applied, MonoType::Int | MonoType::Var(_) | MonoType::Any) {
                    self.error(
                        format!(
                            "Termination measure (`decreases`) must be Int, found {}",
                            applied.display_name()
                        ),
                        expr.span,
                    );
                }
            }
            StmtNode::Assert(cond) => {
                let cond_type = self.check_expr(cond);
                let is_bool_like = matches!(
                    self.subst.apply(&cond_type),
                    MonoType::Int | MonoType::Bool | MonoType::Var(_) | MonoType::Any
                );
                if !is_bool_like {
                    self.error(
                        format!(
                            "Assertion condition must be Bool or Int, found {}",
                            self.subst.apply(&cond_type).display_name()
                        ),
                        cond.span,
                    );
                }
            }
            StmtNode::GhostSet(name, expr, type_ann) => {
                let val_type = self.check_expr(expr);
                let final_type = if let Some(ann) = type_ann {
                    let ann_ty = self.annotation_to_mono(ann);
                    let _ = unify(&mut self.subst, &val_type, &ann_ty, expr.span);
                    self.subst.apply(&ann_ty)
                } else {
                    self.subst.apply(&val_type)
                };
                self.define(name.clone(), final_type);
            }
            StmtNode::UseLemma(lemma_name, args) => {
                let mut arg_types = Vec::new();
                for a in args {
                    arg_types.push(self.check_expr(a));
                }
                if let Some((param_types, _)) = self.func_types.get(lemma_name).cloned() {
                    if param_types.len() != arg_types.len() {
                        self.error(
                            format!(
                                "Lemma '{}' expects {} argument(s), found {}",
                                lemma_name,
                                param_types.len(),
                                arg_types.len()
                            ),
                            stmt.span,
                        );
                    }
                } else {
                    self.error(
                        format!("Unknown lemma '{}'", lemma_name),
                        stmt.span,
                    );
                }
            }
        }
    }

    // ──────────────────────────────────────────
    // Expression type inference
    // ──────────────────────────────────────────

    fn edit_distance(a: &str, b: &str) -> usize {
        let a: Vec<char> = a.chars().collect();
        let b: Vec<char> = b.chars().collect();
        let (m, n) = (a.len(), b.len());
        if m == 0 { return n; }
        if n == 0 { return m; }
        let mut prev: Vec<usize> = (0..=n).collect();
        let mut curr = vec![0usize; n + 1];
        for i in 1..=m {
            curr[0] = i;
            for j in 1..=n {
                let cost = if a[i - 1] == b[j - 1] { 0 } else { 1 };
                curr[j] = (prev[j] + 1).min(curr[j - 1] + 1).min(prev[j - 1] + cost);
            }
            std::mem::swap(&mut prev, &mut curr);
        }
        prev[n]
    }

    fn find_closest_name(&self, needle: &str) -> Option<String> {
        if needle.len() < 2 {
            return None;
        }
        let max_dist = if needle.len() <= 4 { 1 } else { 2 };
        let mut best: Option<(usize, String)> = None;
        for scope in self.env.iter().rev() {
            for cand in scope.keys() {
                if cand.starts_with("_ep_") { continue; }
                let d = Self::edit_distance(needle, cand);
                if d > 0 && d <= max_dist && best.as_ref().map_or(true, |(bd, _)| d < *bd) {
                    best = Some((d, cand.clone()));
                }
            }
        }
        for cand in self.func_types.keys() {
            if cand.starts_with("ep_") || cand.starts_with("_ep_") { continue; }
            let d = Self::edit_distance(needle, cand);
            if d > 0 && d <= max_dist && best.as_ref().map_or(true, |(bd, _)| d < *bd) {
                best = Some((d, cand.clone()));
            }
        }
        best.map(|(_, name)| name)
    }

    fn check_expr(&mut self, expr: &Expr) -> MonoType {
        match &expr.node {
            ExprNode::Integer(_) => MonoType::Int,
            ExprNode::FloatLiteral(_) => MonoType::Float,
            ExprNode::BoolLiteral(_) => MonoType::Bool,
            ExprNode::StringLiteral(_) => MonoType::Str,

            ExprNode::Identifier(name) => {
                if let Some(ty) = self.lookup(name) {
                    ty
                } else if let Some(enum_name) = self.variant_to_enum.get(name).cloned() {
                    // Bare enum variant (no data) — instantiate fresh type vars for generic enums (e.g. None -> Option<?T>)
                    let fresh_args: Vec<MonoType> = self.enum_type_params
                        .get(&enum_name)
                        .cloned()
                        .unwrap_or_default()
                        .iter()
                        .map(|_| self.fresh_var())
                        .collect();
                    MonoType::Enum(enum_name, fresh_args)
                } else if self.func_types.contains_key(name)
                    || self.closure_names.contains(name)
                    || self.struct_defs.contains_key(name)
                    || self.enum_defs.contains_key(name)
                {
                    // A named function used as a value (higher-order functions) or a
                    // type name referenced as a value. Its type is resolved at the
                    // call/use site, so leave it open here.
                    self.fresh_var()
                } else {
                    // Truly undefined: not a local, parameter, variant, function, or type.
                    let hint = if let Some(suggestion) = self.find_closest_name(name) {
                        format!(
                            "Did you mean '{}'? Otherwise define '{}' first with 'Let {} be ...' or 'Remember {} is ...'.",
                            suggestion, name, name, name
                        )
                    } else {
                        format!(
                            "Check the spelling, or define '{}' first with 'Let {} be ...' or 'Remember {} is ...'.",
                            name, name, name
                        )
                    };
                    self.error_with_hint(
                        format!("I don't recognize the name '{}'", name),
                        expr.span,
                        hint,
                    );
                    self.fresh_var()
                }
            }

            ExprNode::Binary(left, op, right) => {
                let lt = self.check_expr(left);
                let rt = self.check_expr(right);
                let lt_r = self.subst.apply(&lt);
                let rt_r = self.subst.apply(&rt);
                
                // Numeric promotion (mixed Int/Float allowed here because codegen
                // explicitly widens the Int operand via `(double)`).
                if lt_r == MonoType::Float || rt_r == MonoType::Float {
                    if !matches!(lt_r, MonoType::Int | MonoType::Bool | MonoType::Any) {
                        if let Err(_) = unify(&mut self.subst, &lt, &MonoType::Float, expr.span) {
                            self.error(
                                format!("Left operand of arithmetic must be numeric, found {}", self.subst.apply(&lt).display_name()),
                                left.span,
                            );
                        }
                    }
                    if !matches!(rt_r, MonoType::Int | MonoType::Bool | MonoType::Any) {
                        if let Err(_) = unify(&mut self.subst, &rt, &MonoType::Float, expr.span) {
                            self.error(
                                format!("Right operand of arithmetic must be numeric, found {}", self.subst.apply(&rt).display_name()),
                                right.span,
                            );
                        }
                    }
                    MonoType::Float
                } else {
                    // A Str operand is allowed in addition ONLY as the "pointer + 0"
                    // cast idiom the self-hosted compiler uses to coerce a string
                    // pointer to int. Any other Str arithmetic (`"abc" + 5`,
                    // `"hello" * 2`) is C pointer arithmetic on a literal — always
                    // a bug — and is rejected.
                    let is_add = matches!(op, Op::Add);
                    let other_is_zero = |e: &Expr| matches!(e.node, ExprNode::Integer(0));
                    let cast_idiom_l = is_add && other_is_zero(right);
                    let cast_idiom_r = is_add && other_is_zero(left);

                    let str_ok = |ty: &MonoType, cast_idiom: bool| -> bool {
                        matches!(ty, MonoType::Int | MonoType::Bool | MonoType::Any | MonoType::DynStr | MonoType::List(_))
                        || (cast_idiom && matches!(ty, MonoType::Str))
                    };
                    
                    if !str_ok(&lt_r, cast_idiom_l) {
                        if let Err(_) = unify(&mut self.subst, &lt, &MonoType::Int, expr.span) {
                            let found = self.subst.apply(&lt);
                            if is_add && matches!(found, MonoType::Str) {
                                self.error_with_hint(
                                    "Cannot use '+' on Text — use 'joined with' to combine text and values.".to_string(),
                                    left.span,
                                    "Example: \"Score: \" joined with score".to_string(),
                                );
                            } else {
                                self.error(
                                    format!("Left side of math must be a number, but found {}", found.display_name()),
                                    left.span,
                                );
                            }
                        }
                    }
                    if !str_ok(&rt_r, cast_idiom_r) {
                        if let Err(_) = unify(&mut self.subst, &rt, &MonoType::Int, expr.span) {
                            let found = self.subst.apply(&rt);
                            if is_add && matches!(found, MonoType::Str) {
                                self.error_with_hint(
                                    "Cannot use '+' on Text — use 'joined with' to combine text and values.".to_string(),
                                    right.span,
                                    "Example: \"Score: \" joined with score".to_string(),
                                );
                            } else {
                                self.error(
                                    format!("Right side of math must be a number, but found {}", found.display_name()),
                                    right.span,
                                );
                            }
                        }
                    }
                    MonoType::Int
                }
            }

            ExprNode::Comparison(left, _op, right) => {
                let _lt = self.check_expr(left);
                let _rt = self.check_expr(right);
                MonoType::Bool
            }

            ExprNode::Logical(left, _op, right) => {
                let _lt = self.check_expr(left);
                let _rt = self.check_expr(right);
                MonoType::Bool
            }

            ExprNode::Call(name, args) => {
                let arg_types: Vec<MonoType> = args.iter().map(|a| self.check_expr(a)).collect();
                
                if let Some((param_types_raw, ret_type_raw)) = self.func_types.get(name).cloned() {
                    // Instantiate: replace all Var IDs with fresh ones so each call
                    // site gets independent type variables. Without this, two calls
                    // to get_list() in different modules would share the same Var IDs,
                    // and the first call's unification (e.g., Var(3)=Str) would
                    // prevent the second call from unifying with Int.
                    let (param_types, ret_type) = self.instantiate(&param_types_raw, &ret_type_raw);

                    // Polymorphic builtins that accept any value type — skip arg type checking
                    // because the C runtime stores all values as long long (ints or pointers).
                    // ep_dlcall*/ep_dlsym are FFI escape hatches where strings pass as int handles.
                    let skip_type_check = matches!(name.as_str(),
                        "append_list" | "get_list" | "set_list" |
                        "map_insert" | "map_set_str" | "map_get_val" | "map_get_str" |
                        "map_contains" | "map_delete" | "map_keys" | "map_size" |
                        "map_values" | "map_has_key" | "free_list" | "free_map" |
                        "ep_auto_to_string" | "display" |
                        // Self-hosted compiler utility functions that handle mixed Int/Str
                        // args (string pointers stored as integers in lists).
                        "display_string" | "screen_write" | "string_concat" | "dec_borrow_count" |
                        "inc_borrow_count" | "map_get" | "map_put" | "create_token"
                    ) || name.starts_with("ep_dlcall");
                    // Check argument count (some builtins like concat are variadic)
                    if !skip_type_check && arg_types.len() != param_types.len() {
                        self.error(
                            format!("Function '{}' expects {} arguments, got {}",
                                name, param_types.len(), arg_types.len()),
                            expr.span,
                        );
                    } else if !skip_type_check {
                        // Read-only container/string builtins auto-deref `borrow x` (`Ref<T>` / `RefMut<T>`)
                        let readonly_auto_deref = matches!(
                            name.as_str(),
                            "length_list" | "ep_len" | "ep_list_last" | "string_length"
                            | "utf8_length" | "byte_length" | "substring" | "utf8_substring"
                            | "utf8_char_at" | "utf8_codepoint_at" | "string_contains"
                            | "string_index_of" | "string_upper" | "string_lower" | "string_trim"
                            | "concat" | "ep_join_text" | "char_at" | "get_character"
                        );
                        // Check argument types (supporting borrow auto-deref, implicit auto-borrow, and TraitObj)
                        for (i, (arg_t, param_t)) in arg_types.iter().zip(param_types.iter()).enumerate() {
                            let r_arg = self.subst.apply(arg_t);
                            let r_param = self.subst.apply(param_t);
                            let eff_arg = if readonly_auto_deref {
                                match &r_arg {
                                    MonoType::Ref(inner) | MonoType::RefMut(inner) => inner.as_ref().clone(),
                                    _ => r_arg.clone(),
                                }
                            } else {
                                r_arg.clone()
                            };
                            // Implicit auto-borrow when callee declares `borrow` or `mut borrow` param
                            let eff_param = match (&eff_arg, &r_param) {
                                (a, MonoType::Ref(inner)) if !matches!(a, MonoType::Ref(_) | MonoType::RefMut(_)) => {
                                    inner.as_ref().clone()
                                }
                                (MonoType::RefMut(a_inner), MonoType::Ref(p_inner)) => {
                                    // Mutable borrow coerces cleanly to shared immutable borrow
                                    let _ = a_inner;
                                    MonoType::RefMut(p_inner.clone())
                                }
                                (a, MonoType::RefMut(inner)) if !matches!(a, MonoType::Ref(_) | MonoType::RefMut(_)) => {
                                    inner.as_ref().clone()
                                }
                                _ => r_param.clone(),
                            };
                            if let Err(_) = self.unify_types(&eff_arg, &eff_param, expr.span) {
                                let resolved_arg = self.subst.apply(arg_t);
                                let resolved_param = self.subst.apply(param_t);
                                self.error_with_hint(
                                    format!("Argument {} of '{}': expected {}, found {}",
                                        i + 1, name, resolved_param.display_name(), resolved_arg.display_name()),
                                    expr.span,
                                    format!("Consider converting the value to {}", resolved_param.display_name()),
                                );
                            }
                        }
                    }
                    ret_type
                } else if let Some(var_t) = self.lookup(name) {
                    // Local closure / HOF variable — instantiate polymorphic `Fun` scheme!
                    let resolved_fn = self.subst.apply(&var_t);
                    if let MonoType::Fun(p_raw, r_raw) = resolved_fn {
                        let (p_inst, r_inst) = self.instantiate(&p_raw, &r_raw);
                        if arg_types.len() == p_inst.len() {
                            for (arg_t, param_t) in arg_types.iter().zip(p_inst.iter()) {
                                let _ = self.unify_types(arg_t, param_t, expr.span);
                            }
                        }
                        self.subst.apply(&r_inst)
                    } else {
                        self.fresh_var()
                    }
                } else if self.closure_names.contains(name) {
                    self.fresh_var()
                } else {
                    // Unknown function — emit error with suggestion
                    let mut best_match: Option<(&str, usize)> = None;
                    for known in self.func_types.keys() {
                        // Check Levenshtein distance
                        let dist = levenshtein_distance(name, known);
                        if dist <= 3 {
                            if best_match.is_none() || dist < best_match.unwrap().1 {
                                best_match = Some((known, dist));
                            }
                        }
                        // Also check if user's name is a suffix/substring of a known function
                        // (handles to_upper → string_upper, index_of → string_index_of)
                        if known.ends_with(name) || known.ends_with(&format!("_{}", name)) {
                            best_match = Some((known, 0));
                        }
                        // Check if stripping common prefixes from user's name matches a suffix
                        // e.g. to_upper → strip "to_" → upper → string_upper ends with upper
                        for prefix in &["to_", "get_", "is_", "do_"] {
                            if let Some(stripped) = name.strip_prefix(prefix) {
                                if known.ends_with(stripped) && stripped.len() >= 3 {
                                    best_match = Some((known, 0));
                                }
                            }
                        }
                    }
                    if let Some((suggestion, _)) = best_match {
                        self.error_with_hint(
                            format!("Unknown function '{}'", name),
                            expr.span,
                            format!("Did you mean '{}'?", suggestion),
                        );
                    } else {
                        self.error(
                            format!("Unknown function '{}'. Use --list-builtins to see available functions.", name),
                            expr.span,
                        );
                    }
                    self.fresh_var()
                }
            }

            ExprNode::Channel => MonoType::Int,
            ExprNode::Receive(inner) => {
                let _chan_type = self.check_expr(inner);
                MonoType::Int
            }

            ExprNode::Borrow(inner) => {
                let inner_type = self.check_expr(inner);
                MonoType::Ref(Box::new(inner_type))
            }
            ExprNode::MutBorrow(inner) => {
                let inner_type = self.check_expr(inner);
                MonoType::RefMut(Box::new(inner_type))
            }

            ExprNode::FieldAccess(obj, field_name) => {
                let obj_type = self.check_expr(obj);
                let resolved_raw = self.subst.apply(&obj_type);
                let resolved = match resolved_raw {
                    MonoType::Ref(inner) | MonoType::RefMut(inner) => self.subst.apply(&inner),
                    other => other,
                };
                
                if let MonoType::Struct(struct_name, struct_args) = &resolved {
                    if let Some(fields) = self.struct_defs.get(struct_name).cloned() {
                        if let Some((_, field_type)) = fields.iter().find(|(n, _)| n == field_name) {
                            let mut tp_map = HashMap::new();
                            if let Some(tps) = self.struct_type_params.get(struct_name).cloned() {
                                for (tp, arg) in tps.iter().zip(struct_args.iter()) {
                                    tp_map.insert(tp.clone(), arg.clone());
                                }
                            }
                            return self.substitute_type_params(field_type, &tp_map);
                        } else {
                            self.error(
                                format!("Struct '{}' has no field '{}'", struct_name, field_name),
                                expr.span,
                            );
                        }
                    }
                }
                self.fresh_var()
            }

            ExprNode::StructCreate(struct_name, field_exprs) => {
                let mut type_args = Vec::new();
                let mut tp_map = HashMap::new();
                if let Some(tps) = self.struct_type_params.get(struct_name).cloned() {
                    for tp in &tps {
                        let fv = self.fresh_var();
                        tp_map.insert(tp.clone(), fv.clone());
                        type_args.push(fv);
                    }
                }
                if let Some(fields) = self.struct_defs.get(struct_name).cloned() {
                    for (fname, fexpr) in field_exprs {
                        let expr_type = self.check_expr(fexpr);
                        if let Some((_, raw_expected)) = fields.iter().find(|(n, _)| n == fname) {
                            let expected_type = self.substitute_type_params(raw_expected, &tp_map);
                            if let Err(_) = unify(&mut self.subst, &expr_type, &expected_type, fexpr.span) {
                                self.error(
                                    format!("Field '{}' of '{}': expected {}, found {}",
                                        fname, struct_name,
                                        self.subst.apply(&expected_type).display_name(),
                                        self.subst.apply(&expr_type).display_name()),
                                    fexpr.span,
                                );
                            }
                        } else {
                            self.error(
                                format!("Struct '{}' has no field '{}'", struct_name, fname),
                                fexpr.span,
                            );
                        }
                    }
                } else {
                    for (_, fexpr) in field_exprs {
                        let _ = self.check_expr(fexpr);
                    }
                    self.error(
                        format!("Unknown struct '{}'", struct_name),
                        expr.span,
                    );
                }
                MonoType::Struct(struct_name.clone(), type_args)
            }

            ExprNode::EnumCreate(enum_name, variant_name, args) => {
                let actual_enum = if enum_name.is_empty() {
                    self.variant_to_enum.get(variant_name).cloned().unwrap_or_default()
                } else {
                    enum_name.clone()
                };

                let mut type_args = Vec::new();
                let mut tp_map = HashMap::new();
                if let Some(tps) = self.enum_type_params.get(&actual_enum).cloned() {
                    for tp in &tps {
                        let fv = self.fresh_var();
                        tp_map.insert(tp.clone(), fv.clone());
                        type_args.push(fv);
                    }
                }
                
                // Type check variant args against declared field types (instantiated for generics)
                let variant_fields = self.enum_defs.get(&actual_enum)
                    .and_then(|variants| variants.iter().find(|(vn, _)| vn == variant_name))
                    .map(|(_, fields)| fields.clone());

                if let Some(fields) = variant_fields {
                    if args.len() != fields.len() {
                        self.error(
                            format!("Enum variant '{}::{}' expects {} argument(s), found {}",
                                actual_enum, variant_name, fields.len(), args.len()),
                            expr.span,
                        );
                    }
                    for (i, arg) in args.iter().enumerate() {
                        let arg_type = self.check_expr(arg);
                        if i < fields.len() {
                            let (ref field_name, ref raw_expected) = fields[i];
                            let expected_type = self.substitute_type_params(raw_expected, &tp_map);
                            if let Err(_) = unify(&mut self.subst, &arg_type, &expected_type, arg.span) {
                                self.error(
                                    format!("Enum variant '{}::{}', field '{}': expected {}, found {}",
                                        actual_enum, variant_name, field_name,
                                        self.subst.apply(&expected_type).display_name(),
                                        self.subst.apply(&arg_type).display_name()),
                                    arg.span,
                                );
                            }
                        }
                    }
                } else {
                    // Variant not found in enum def — just check args without field matching
                    for arg in args {
                        let _t = self.check_expr(arg);
                    }
                }
                
                MonoType::Enum(actual_enum, type_args)
            }

            ExprNode::MethodCall(obj, method_name, args) => {
                let obj_type = self.check_expr(obj);
                let resolved_raw = self.subst.apply(&obj_type);
                let resolved = match resolved_raw {
                    MonoType::Ref(inner) | MonoType::RefMut(inner) => self.subst.apply(&inner),
                    other => other,
                };
                
                let arg_types: Vec<MonoType> = args.iter().map(|arg| self.check_expr(arg)).collect();

                // Dynamic trait object method call (`any Printable`)
                if let MonoType::TraitObj(trait_name) = &resolved {
                    if let Some(methods) = self.trait_defs.get(trait_name).cloned() {
                        if let Some((_, param_types_raw, ret_type_raw)) = methods.iter().find(|(m, _, _)| m == method_name) {
                            let (param_types, ret_type) = self.instantiate(param_types_raw, ret_type_raw);
                            if arg_types.len() != param_types.len() {
                                self.error(
                                    format!("Trait method '{}.{}' expects {} argument(s), got {}",
                                        trait_name, method_name, param_types.len(), arg_types.len()),
                                    expr.span,
                                );
                            } else {
                                for (i, (arg_t, param_t)) in arg_types.iter().zip(param_types.iter()).enumerate() {
                                    if self.unify_types(arg_t, param_t, expr.span).is_err() {
                                        self.error(
                                            format!("Argument {} of '{}.{}': expected {}, found {}",
                                                i + 1, trait_name, method_name,
                                                self.subst.apply(param_t).display_name(),
                                                self.subst.apply(arg_t).display_name()),
                                            expr.span,
                                        );
                                    }
                                }
                            }
                            return ret_type;
                        } else {
                            self.error(
                                format!("Trait '{}' has no method '{}'", trait_name, method_name),
                                expr.span,
                            );
                        }
                    }
                    return self.fresh_var();
                }
                
                let receiver_name = match &resolved {
                    MonoType::Struct(s, _) => Some(s.clone()),
                    MonoType::Enum(e, _) => Some(e.clone()),
                    _ => None,
                };
                if let Some(type_name) = receiver_name {
                    if let Some((param_types_raw, ret_type_raw)) = self.method_types.get(&(type_name.clone(), method_name.clone())).cloned() {
                        let (param_types, ret_type) = self.instantiate(&param_types_raw, &ret_type_raw);
                        if arg_types.len() != param_types.len() {
                            self.error(
                                format!("Method '{}.{}' expects {} argument(s), got {}",
                                    type_name, method_name, param_types.len(), arg_types.len()),
                                expr.span,
                            );
                        } else {
                            for (i, (arg_t, param_t)) in arg_types.iter().zip(param_types.iter()).enumerate() {
                                if unify(&mut self.subst, arg_t, param_t, expr.span).is_err() {
                                    self.error(
                                        format!("Argument {} of '{}.{}': expected {}, found {}",
                                            i + 1, type_name, method_name,
                                            self.subst.apply(param_t).display_name(),
                                            self.subst.apply(arg_t).display_name()),
                                        expr.span,
                                    );
                                }
                            }
                        }
                        return ret_type;
                    } else {
                        self.error(
                            format!("Type '{}' has no method '{}'", type_name, method_name),
                            expr.span,
                        );
                    }
                }
                self.fresh_var()
            }

            ExprNode::UnaryNot(inner) => {
                let _t = self.check_expr(inner);
                MonoType::Bool
            }

            ExprNode::UnaryNeg(inner) => {
                let inner_t = self.check_expr(inner);
                let resolved = self.subst.apply(&inner_t);
                if resolved == MonoType::Float {
                    MonoType::Float
                } else if matches!(resolved, MonoType::Int | MonoType::Bool | MonoType::Any | MonoType::Var(_)) {
                    resolved
                } else {
                    self.error(
                        format!("Unary '-' requires numeric operand, found {}", resolved.display_name()),
                        inner.span,
                    );
                    MonoType::Int
                }
            }

            ExprNode::TryExpr(inner) => {
                let _t = self.check_expr(inner);
                MonoType::Int // try returns an error code
            }

            ExprNode::Closure(params, body) => {
                self.push_scope();
                let param_types: Vec<MonoType> = params.iter()
                    .map(|name| {
                        let tv = self.fresh_var();
                        self.define(name.clone(), tv.clone());
                        tv
                    })
                    .collect();

                // A `return` inside a closure returns from the closure, not the
                // enclosing function — so the outer declared return type must not
                // apply while checking the closure body.
                let saved_ret = self.current_return_type.take();
                let mut last_type = MonoType::Unit;
                for s in body {
                    self.check_stmt(s);
                    // Track return type from last statement
                    if let StmtNode::Return(expr) = &s.node {
                        last_type = self.check_expr(expr);
                    }
                }
                self.current_return_type = saved_ret;
                self.pop_scope();

                MonoType::Fun(param_types, Box::new(last_type))
            }

            ExprNode::Await(inner) => {
                let inner_type = self.check_expr(inner);
                let resolved = self.subst.apply(&inner_type);
                if let MonoType::Future(result_type) = resolved {
                    *result_type
                } else {
                    // Await on a non-future — it's still valid in current ErnosPlain
                    inner_type
                }
            }

            ExprNode::ListLiteral(elements) => {
                // Unify every element against a single element type so a literal
                // like [1, "x"] is rejected. `Any` still unifies with everything,
                // so intentionally-heterogeneous data via Any is unaffected.
                let elem_var = self.fresh_var();
                for elem in elements {
                    let elem_type = self.check_expr(elem);
                    if unify(&mut self.subst, &elem_var, &elem_type, expr.span).is_err() {
                        let prev = self.subst.apply(&elem_var);
                        let found = self.subst.apply(&elem_type);
                        self.error_with_hint(
                            format!(
                                "List elements have conflicting types: {} and {}",
                                prev.display_name(), found.display_name()
                            ),
                            expr.span,
                            "All elements of a list literal must share one type.".into(),
                        );
                    }
                }
                MonoType::List(Box::new(self.subst.apply(&elem_var)))
            }

            ExprNode::MapLiteral(entries) => {
                let key_var = self.fresh_var();
                let val_var = self.fresh_var();
                for (k, v) in entries {
                    let kt = self.check_expr(k);
                    if unify(&mut self.subst, &key_var, &kt, k.span).is_err() {
                        let prev = self.subst.apply(&key_var);
                        let found = self.subst.apply(&kt);
                        self.error_with_hint(
                            format!(
                                "Map keys have conflicting types: {} and {}",
                                prev.display_name(), found.display_name()
                            ),
                            k.span,
                            "All keys of a map literal must share one type.".into(),
                        );
                    }
                    let vt = self.check_expr(v);
                    if unify(&mut self.subst, &val_var, &vt, v.span).is_err() {
                        let prev = self.subst.apply(&val_var);
                        let found = self.subst.apply(&vt);
                        self.error_with_hint(
                            format!(
                                "Map values have conflicting types: {} and {}",
                                prev.display_name(), found.display_name()
                            ),
                            v.span,
                            "All values of a map literal must share one type.".into(),
                        );
                    }
                }
                MonoType::Map(
                    Box::new(self.subst.apply(&key_var)),
                    Box::new(self.subst.apply(&val_var)),
                )
            }
            ExprNode::Old(inner) => self.check_expr(inner),
            ExprNode::ForAll { var, domain, body } | ExprNode::Exists { var, domain, body } => {
                let bound_ty = match domain {
                    crate::ast::QuantDomain::Range(lo, hi) => {
                        let _ = self.check_expr(lo);
                        let _ = self.check_expr(hi);
                        MonoType::Int
                    }
                    crate::ast::QuantDomain::List(xs) => {
                        let lt = self.check_expr(xs);
                        match self.subst.apply(&lt) {
                            MonoType::List(elem) => *elem,
                            _ => MonoType::Any,
                        }
                    }
                };
                self.push_scope();
                self.define(var.clone(), bound_ty);
                let bty = self.check_expr(body);
                let is_bool_like = matches!(
                    self.subst.apply(&bty),
                    MonoType::Int | MonoType::Bool | MonoType::Var(_) | MonoType::Any
                );
                if !is_bool_like {
                    self.error(
                        format!(
                            "Quantifier body must be Bool or Int, found {}",
                            self.subst.apply(&bty).display_name()
                        ),
                        body.span,
                    );
                }
                self.pop_scope();
                MonoType::Bool
            }
            ExprNode::Hole(hint) => {
                let expected_var = self.fresh_var();
                let mut locals_map: HashMap<String, MonoType> = HashMap::new();
                for scope in &self.env {
                    for (k, v) in scope {
                        locals_map.insert(k.clone(), v.clone());
                    }
                }
                let locals: Vec<(String, MonoType)> = locals_map.into_iter().collect();
                self.pending_holes.push(PendingHole {
                    span: expr.span,
                    hint: hint.clone(),
                    fn_name: if self.current_fn_name.is_empty() {
                        "<top-level>".to_string()
                    } else {
                        self.current_fn_name.clone()
                    },
                    expected_var: expected_var.clone(),
                    locals,
                    contracts: self.current_fn_contracts.clone(),
                });
                expected_var
            }
        }
    }

    // ──────────────────────────────────────────
    // Public interface
    // ──────────────────────────────────────────

    /// Run type checking on a program. Returns errors found.
    pub fn check(program: &Program) -> Vec<TypeError> {
        let mut checker = TypeChecker::new();
        checker.check_program(program);
        checker.errors
    }

    /// Run type checking, returning both errors and warnings
    pub fn check_full(program: &Program) -> (Vec<TypeError>, Vec<TypeError>) {
        let mut checker = TypeChecker::new();
        checker.check_program(program);
        (checker.errors, checker.warnings)
    }

    /// Run type checking, returning errors, warnings, and resolved typed holes (`?`)
    pub fn check_full_with_holes(program: &Program) -> (Vec<TypeError>, Vec<TypeError>, Vec<HoleInfo>) {
        let mut checker = TypeChecker::new();
        checker.check_program(program);
        (checker.errors, checker.warnings, checker.holes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lexer::Lexer;
    use crate::parser::Parser;

    fn check_source(source: &str) -> Vec<TypeError> {
        let mut lexer = Lexer::new(source);
        let tokens = lexer.tokenize().expect("Lexer error");
        let mut parser = Parser::new(tokens);
        let program = parser.parse_program().expect("Parser error");
        TypeChecker::check(&program)
    }

    #[test]
    fn test_valid_program() {
        let errors = check_source(
            "define main:\n    set x to 42\n    display x\n    return 0"
        );
        assert!(errors.is_empty(), "Expected no errors, got: {:?}", errors);
    }

    #[test]
    fn test_struct_field_access() {
        let errors = check_source(
            "define structure User:\n    field name as Str\n    field age as Int\n\ndefine main:\n    set user to create User:\n        name is \"Alice\"\n        age is 30\n    display user.name\n    return 0"
        );
        assert!(errors.is_empty(), "Expected no errors, got: {:?}", errors);
    }

    #[test]
    fn test_arithmetic_types() {
        let errors = check_source(
            "define add with a as Int and b as Int returning Int:\n    return a plus b\n\ndefine main:\n    set result to add(10 and 20)\n    display result\n    return 0"
        );
        assert!(errors.is_empty(), "Expected no errors, got: {:?}", errors);
    }

    fn check_source_full(source: &str) -> (Vec<TypeError>, Vec<TypeError>) {
        let mut lexer = Lexer::new(source);
        let tokens = lexer.tokenize().expect("Lexer error");
        let mut parser = Parser::new(tokens);
        let program = parser.parse_program().expect("Parser error");
        TypeChecker::check_full(&program)
    }

    #[test]
    fn test_trait_missing_method() {
        let errors = check_source(
            "define trait Printable:\n    define to_string returning Str\n\ndefine structure Point:\n    field x as Int\n\nimplement Printable for Point:\n    define wrong_name returning Str:\n        return \"hello\""
        );
        assert!(!errors.is_empty(), "Expected error for missing trait method");
        assert!(errors[0].message.contains("requires method 'to_string'"),
            "Expected missing method error, got: {}", errors[0].message);
    }

    #[test]
    fn test_exhaustive_match_warning() {
        let (errors, warnings) = check_source_full(
            "define choice Color:\n    variant Red\n    variant Blue\n    variant Green\n\ndefine main:\n    set c to Red\n    check c:\n        if Red:\n            display 1\n    return 0"
        );
        assert!(errors.is_empty(), "Expected no errors, got: {:?}", errors);
        assert!(!warnings.is_empty(), "Expected warnings for non-exhaustive match");
        let has_exhaustive_warning = warnings.iter().any(|w| w.message.contains("Non-exhaustive"));
        assert!(has_exhaustive_warning, "Expected exhaustive match warning, got: {:?}", warnings);
    }

    #[test]
    fn test_trait_valid_impl() {
        let errors = check_source(
            "define trait Printable:\n    define to_string returning Str\n\ndefine structure Point:\n    field x as Int\n\nimplement Printable for Point:\n    define to_string returning Str:\n        return \"Point\""
        );
        assert!(errors.is_empty(), "Expected no errors for valid trait impl, got: {:?}", errors);
    }

    #[test]
    fn test_hm_let_polymorphism_traits_and_borrow_autoderef() {
        // 1. HM let-polymorphism: unannotated `id` called at both Int and Str; Str + 1 rejected
        let ok_poly = check_source(
            "define id with x:\n    return x\n\ndefine main:\n    set a to id(42) plus 1\n    set b to id(\"hi\")\n    display a\n    display b\n    return 0"
        );
        assert!(ok_poly.is_empty(), "HM let-poly should accept id(42)+1 and id(\"hi\"), got: {:?}", ok_poly);

        let bad_poly = check_source(
            "define id with x:\n    return x\n\ndefine main:\n    set bad to id(\"hi\") plus 1\n    return bad"
        );
        assert!(!bad_poly.is_empty(), "HM let-poly must reject id(\"hi\") + 1");

        // 2. Trait associated types + dynamic trait object `any Describable`
        let ok_trait = check_source(
            "define trait Container:\n    type Item\n    define first returning Item\n\ndefine structure IntBox:\n    field val as Int\n\nimplement Container for IntBox:\n    type Item is Int\n    define first returning Int:\n        return self.val\n\ndefine trait Describable:\n    define describe returning Str\n\nimplement Describable for IntBox:\n    define describe returning Str:\n        return \"box\"\n\ndefine show_any with item as any Describable:\n    display item.describe()\n    return 0\n\ndefine main:\n    set b to create IntBox:\n        val is 7\n    show_any(b)\n    return b.first()"
        );
        assert!(ok_trait.is_empty(), "Associated types + `any Trait` should pass, got: {:?}", ok_trait);

        let missing_assoc = check_source(
            "define trait Container:\n    type Item\n    define first returning Item\n\ndefine structure IntBox:\n    field val as Int\n\nimplement Container for IntBox:\n    define first returning Int:\n        return self.val"
        );
        assert!(
            missing_assoc.iter().any(|e| e.message.contains("associated type 'Item'")),
            "Missing associated type must error, got: {:?}",
            missing_assoc
        );

        // 3. `borrow` auto-deref on container/string builtins & implicit auto-borrow on `borrow` params
        let ok_borrow = check_source(
            "define measure with borrow xs as List returning Int:\n    return length_list(xs)\n\ndefine main:\n    set nums to [1, 2, 3]\n    return measure(nums)"
        );
        assert!(ok_borrow.is_empty(), "borrow auto-deref & auto-borrow should pass, got: {:?}", ok_borrow);
    }
}
