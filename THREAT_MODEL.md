# ErnosPlain Verification & Safety Threat Model

This document specifies what ErnosPlain's static verification pipeline (`--verify`), formal proof kernel (`ErnosTT`, `--check-proofs`), proof-carrying MIR optimizer (`--emit-mir-opt`), ARM64/x86-64 machine-code translation validator (`--native --verify-native`), deterministic zero-GC ownership mode (`--no-gc` / `Without GC.`), contract system (`requires`, `ensures`, `invariant`, `decreases`, `assert`, `ghost`, `lemma`, `by`, `forall`/`exists`), totality guarantees (`total` / `It always finishes.`), trusted FFI boundary (`trusted external define`), and content-hashed verification cache **do** and **do not** guarantee, and enumerates the Trusted Computing Base (TCB).

---

## 1. Security & Soundness Goals

When a program compiles cleanly under `ernos --verify` (or `epc --verify`), the compiler guarantees the following within the stated TCB and assumptions:

1. **Precondition, Postcondition & Assertion Enforcement (`requires` / `ensures` / `assert`)**
   - Every `requires` clause on a function, method, lemma, or `trusted external define` is either **statically proven** at every call site or rejected under `--verify` (`E0051` when statically violated, `E0054` when unproven).
   - Under default compilation (without `--verify`), statically violated contracts (`E0051`, `E0052`, `E0053`) are still **hard compile-time errors**; unproven obligations fall back to runtime checks via `ep_contract_fail(...)`, which immediately prints a structured diagnostic to `stderr` and aborts (`exit(1)`).
   - Every `ensures` clause is verified against every `return` path in the function using `result`, entry-state snapshots `old(expr)`, and quantified formulas (`forall`/`exists`, `for every ... satisfies ...`, `there exists ... satisfies ...`). Statically proven postconditions, assertions, and loop invariants are elided from generated C (`/* ensures proven statically */`, `/* assert proven statically */`); unproven ones remain runtime-checked.
2. **Ghost & Lemma Proof Code (`ghost` / `lemma` / `by` / `Ghost let` / `Ghost set`)**
   - `ghost` functions, `lemma` declarations, `Ghost let`/`Ghost set` bindings, and `By <lemma>(...).` invocations exist strictly for compile-time verification.
   - Ghost functions may only be called from other ghost/lemma contexts or via `By <lemma>(...)` — calling a ghost function from runtime code is rejected statically (`E0056`).
   - All ghost functions, ghost bindings, and `By` statements are **100% erased** during MIR optimization and code generation (C, ARM64 native, x86-64 native, and self-hosted `epc`), producing zero bytes of runtime code and zero runtime allocations.
3. **Independently-Auditable Proof Kernel (`ErnosTT`) & Optional SMT Bridge**
   - Every statically discharged verification obligation emits a structured `ProofCertificate` checked independently by the small trusted kernel (`src/proof_kernel.rs`, `--check-proofs`, `--emit-proofs`).
   - The proof kernel validates dependent arithmetic derivations including multi-variable Linear Integer Arithmetic (Fourier-Motzkin elimination with Farkas multipliers and integer GCD cuts), quantifier instantiation/skolemization, symbolic relational chains, and lemma modus ponens — separating *proof search* (untrusted) from *proof checking* (small trusted kernel).
   - Optional external SMT-LIB2 export and solver cross-checking (`--emit-smt`, `--smt=auto|z3|cvc5|off` in `src/smt.rs`) can discharge additional obligations outside the built-in LIA fragment without adding any Rust crate dependencies.
4. **Inductive Loops, Binary-Search Intervals & Mutual-Recursion Termination (`total`)**
   - Functions and methods marked `total` (or containing `It always finishes.` / `always finishes` / `never crashes`) must:
     - Contain no unresolved typed holes (`?`, `???`, `todo`, `to be decided`) (`E0056`).
     - Prove all division and modulo divisors non-zero (`E0056`).
     - Supply a termination measure (`decreases` / `Decreasing <expr>.`) for every `repeat while` loop (`E0055`), which is **inductively verified**: invariants are checked at loop entry, preserved across every branch of the loop body (`E0053`/`E0054`), and the `decreases` measure is proven non-negative and strictly decreasing on every iteration (including midpoint binary-search expressions such as `lo + (hi - lo) / 2` with `hi - lo` decreasing).
     - Terminate across **direct and mutually recursive** call cycles via Tarjan Strongly Connected Component (SCC) analysis (`E0055` if a recursive or mutually recursive cycle lacks a strictly decreasing non-negative measure).
     - Only invoke pure built-ins, other `total` functions/methods, or `trusted external define` FFI declarations (`E0056`). Calling non-total user functions, untrusted external FFI functions, or impure/I/O built-ins is rejected statically.
5. **Modular Opaque-by-Default Verification**
   - Callers verify solely against a callee's **contract signature** (`requires`, `ensures`, `total`, `trusted`, `ghost`, `nogc`), never by peeking into or unfolding the callee's implementation body.
   - Changing a callee's body without altering its contract preserves caller proofs and hits the caller's verification cache.
   - Weakening a callee's `ensures` or strengthening its `requires` immediately invalidates every caller's cache fingerprint and forces re-verification.
6. **Proof-Carrying MIR Optimization & Machine-Code Translation Validation**
   - `src/mir_opt.rs` (`--emit-mir-opt`) performs proof-backed check elision, ghost erasure, constant folding/propagation, dead-branch pruning, and dead-store/dead-block elimination, followed by independent MIR translation validation (`validate_mir_function`) checking CFG well-formedness, ghost erasure, and proof backing for every elided check.
   - `src/machine_model.rs` (`--native --verify-native`) parses emitted ARM64 (AAPCS64) and x86-64 (System V AMD64) assembly into formal machine-instruction IR and validates ghost erasure, non-zero division guards vs. proof-elided divisions, stack pointer balance, 16-byte ABI stack alignment, callee-saved register preservation, and exact symbolic/concrete return-value equivalence against the verified MIR.
7. **Deterministic Zero-GC Ownership Mode (`--no-gc` / `nogc` / `Without GC.`)**
   - Functions annotated with `nogc` / `Without GC.` (or whole programs compiled with `--no-gc`) run with **zero garbage collector roots** (`0` `ep_gc_push_root` calls) and **zero GC pauses**.
   - `src/ownership.rs` enforces linear/affine ownership (rejecting use-after-move with `E0058`) and computes NLL-guided deterministic `MirInstr::Drop` points; codegen emits `ep_nogc_alloc_*` / `ep_nogc_drop_*` deterministic RAII reclamation plus move null-out, and `main` verifies zero leaked allocations via `ep_nogc_assert_zero_leaks()` at program exit.
8. **Proven Bounds-Check & Division-Check Elimination**
   - `get_list(xs, i)` / `set_list(xs, i, v)` checks are elided to direct array indexing (`((EpList*)xs)->data[i]`) **only** when the verifier proves both `i >= 0` and `i < length_list(xs)` along the enclosing CFG/path.
   - Integer `/` and `%` zero-divisor guards are elided to `ep_div_nonzero` / `ep_mod_nonzero` (C) or direct `sdiv`/`idiv` (native) **only** when the verifier proves `divisor != 0` statically. (`LLONG_MIN / -1` overflow protection is preserved in `ep_div_nonzero`.)
9. **Typed Holes Never Ship in Binaries**
   - Any unresolved typed hole (`?`, `???`, `todo`, `todo("hint")`, `to be decided`) emits `E0050` (with inferred expected type, in-scope locals, and active contracts in both human and `--diag-format=json` output) and halts compilation before code generation.

---

## 2. Trusted Computing Base (TCB)

The soundness of any verified ErnosPlain binary depends on the correctness of the following components:

| Component | Files | Role in TCB |
|---|---|---|
| **Multilingual Normalizer & Frontend** | `src/i18n.rs`, `src/i18n_tables.rs`, `src/lexer.rs`, `src/parser.rs` (and self-hosted `ep_i18n.ep`, `ep_lexer.ep`, `ep_parser.ep`) | Canonicalizes 10 languages and Fluid Prose into the AST; preserves contract, ghost/lemma, quantifier, totality, and `nogc` clauses and spans. |
| **Type, Borrow & Ownership Checkers** | `src/type_check.rs`, `src/borrow_check.rs`, `src/ownership.rs` (and `ep_check.ep`) | Enforces type safety, linear/affine ownership (`E0058`), NLL-guided deterministic drops, non-escaping borrows, and thread `Send` safety. |
| **Small Proof Kernel (`ErnosTT`)** | `src/proof_kernel.rs` | Independently audits every `ProofCertificate` emitted by the verifier (`--check-proofs`); checks LIA Farkas/Fourier-Motzkin derivations, GCD cuts, quantifier instantiation, and lemma modus ponens. |
| **MIR, Static Verifier & Translation Validators** | `src/mir.rs`, `src/verifier.rs`, `src/mir_opt.rs`, `src/machine_model.rs` (and `ep_verify_contracts` in `ep_check.ep`) | Lowers AST to typed CFG MIR, discharges contracts/inductive loops/quantifiers/SCC termination, validates proof-carrying MIR optimizations, and validates ARM64/x86-64 machine code against MIR. |
| **Optional External SMT Bridge** | `src/smt.rs` | Optional SMT-LIB2 exporter/driver (`--smt=z3|cvc5`, off by default when built-in kernel suffices). If enabled, the invoked external solver enters the TCB for SMT-discharged goals. |
| **Verification Cache** | `src/verify_cache.rs` | Pure-Rust FIPS 180-4 SHA-256 content-addressed cache under `.ernos_cache/verify/`. Computes per-declaration hashes over canonical AST + transitive callee contract/totality/ghost/FFI fingerprints. |
| **Codegen & Native Backends** | `src/optimizer.rs`, `src/codegen.rs`, `src/native_codegen.rs`, `src/x86_64_codegen.rs` (and `ep_optimizer.ep`, `ep_codegen.ep`) | Erases ghost/lemma code, preserves contract boundaries, emits runtime checks, zero-GC deterministic drops, and proven check elisions. Native backends are cross-checked by `src/machine_model.rs`. |
| **C Runtime & Native Toolchain** | `runtime/ep_runtime.c` (embedded into `ep_runtime_gen.ep`), `clang` / `gcc`, OS kernel & libc | Implements GC heap, `ep_nogc_*` deterministic allocator + leak assertion, lists/maps/strings, `ep_contract_fail`, `ep_div_nonzero`, `ep_mod_nonzero`, threads, and channels. |
| **`trusted external define` Axioms** | User `.ep` FFI declarations | Explicitly audited assumptions bridging native C libraries into verified/total ErnosPlain code (see Section 3). |

---

## 3. FFI Trust Boundary (`trusted external define`)

External C functions are **untrusted by default**:

- `external define foo with ...` cannot be called from `total` functions (`E0056`).
- `trusted external define foo with ...` explicitly adds an **FFI axiom** to the TCB:
  - Its `requires` clauses are checked at every ErnosPlain call site (statically under `--verify`, or statically + runtime).
  - Its `ensures` clauses are assumed as postconditions on the return value without inspecting the C implementation.
  - It is permitted inside `total` functions (the author asserts that the C symbol terminates and does not crash when its `requires` holds).
- **Auditing rule**: grep for `trusted external` (or localized equivalents) during code review. Every occurrence is an unverified axiom that must be audited against the backing C symbol.

---

## 4. Verification Cache Soundness (Anti-Stale-Cache Defense)

A classic pitfall in incremental contract verifiers is **stale cache hits**: caching a caller's verification result by its own AST hash alone allows a callee's contract (or an FFI axiom) to weaken without re-verifying callers.

ErnosPlain prevents this structurally in `src/verify_cache.rs`:

1. Each function `F`'s cache key is `SHA-256(CACHE_SCHEMA_VERSION || strict_flag || canonical_ast(F) || sorted_callee_contract_fingerprints(F))`.
2. A callee's contract fingerprint hashes **only** its interface: parameter names, `is_total`, `is_ghost`, `is_nogc`, `is_external`, `is_trusted`, canonical `requires` clauses, and canonical `ensures` clauses — **never** the callee's body.
3. Consequently:
   - Editing a callee's implementation body without changing its contract yields the exact same fingerprint → **safe cache hit** on callers.
   - Weakening a callee's `ensures`, strengthening its `requires`, flipping `total`/`ghost`/`nogc`, or changing a `trusted external define` axiom alters the callee's fingerprint → **deterministic cache miss** and mandatory re-verification of every affected caller.
4. Pass `--no-verify-cache` to bypass `.ernos_cache/` completely (e.g., for clean CI audits). `.ernos_cache/` is gitignored and contains only non-executable proof metadata (never cached C or object files).

---

## 5. Known Limitations & Non-Goals

ErnosPlain's core verifier, proof kernel, MIR translation validator, and ARM64/x86-64 machine-model validator are **zero-dependency** pure Rust (no mandatory external SMT solver binary in the default TCB):

- **Non-Linear Arithmetic**: Built-in `ErnosTT` covers Linear Integer Arithmetic (multi-variable Fourier-Motzkin + Farkas multipliers + GCD cuts), interval bounds, symbolic relational deltas, midpoint divisions (`(a + b) / 2`, `lo + (hi - lo) / 2`), list lengths, and bounded universal/existential quantifiers. General non-linear polynomial arithmetic (e.g., arbitrary `x * y * z` identities) or bit-vector theorems are conservatively classified as `Unproven` (`E0054` under `--verify`, or runtime-checked by default) unless discharged via optional `--smt=z3|cvc5` or user-supplied `lemma` axioms.
- **Native Backend Scope**: `src/native_codegen.rs` (ARM64) and `src/x86_64_codegen.rs` (x86-64) + `src/machine_model.rs` formally verify pure/integer/contracted native routines directly to assembly; full dynamic runtime features (maps, closures, async, HTTP/TLS) compile via the C backend with deterministic zero-GC (`--no-gc`) or generational GC.
- **Heap Aliasing & Concurrent Mutation**: Quantified list facts and linear ownership (`E0058`) prevent aliasing bugs in pure ErnosPlain zero-GC code; concurrent mutation through raw C FFI pointers remains outside the static model (ErnosPlain's channels and `Send` borrow checker govern pure ErnosPlain concurrency).
- **Floating-Point & Integer Overflow**: Integer arithmetic models 64-bit signed integers (`i64` / `long long`). `LLONG_MIN / -1` is explicitly guarded in `ep_div_nonzero`.
- **Self-Hosted `epc` Scope**: The self-hosted compiler (`epc`) implements contracts, totality, ghost/lemma erasure, quantifiers, inductive loop preservation, zero-GC (`--no-gc` / `Without GC.`), bounds/div elision, typed holes, 10-language prose round-trip, and JSON diagnostics on every invocation (`--no-verify-cache` is a no-op). Independent `ErnosTT` certificate auditing (`--check-proofs`), MIR translation validation (`--emit-mir-opt`), SMT-LIB2 export (`--emit-smt`), and ARM64/x86-64 machine-model verification (`--verify-native`) run in the Rust `ernos` compiler.
- **Side Channels & Resource Exhaustion**: Memory exhaustion (OOM), OS stack overflow from unbounded recursion depth, and timing/cache side channels are out of scope.

---

## 6. Reporting Vulnerabilities

If you find a soundness bug in the verifier, proof kernel, MIR/machine-code translation validator, ownership/zero-GC pass, borrow checker, bounds-check elision, cache invalidation, or runtime (`runtime/ep_runtime.c`), please report it privately using GitHub's **Security → Report a vulnerability** workflow on this repository.
