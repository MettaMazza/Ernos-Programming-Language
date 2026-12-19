# ErnosPlain Verification & Safety Threat Model

This document specifies what ErnosPlain's static verification pipeline (`--verify`), contract system (`requires`, `ensures`, `invariant`, `decreases`), totality guarantees (`total` / `It always finishes.`), trusted FFI boundary (`trusted external define`), and content-hashed verification cache **do** and **do not** guarantee, and enumerates the Trusted Computing Base (TCB).

---

## 1. Security & Soundness Goals

When a program compiles cleanly under `ernos --verify` (or `epc --verify`), the compiler guarantees the following within the stated TCB and assumptions:

1. **Precondition & Postcondition Enforcement (`requires` / `ensures`)**
   - Every `requires` clause on a function, method, or `trusted external define` is either **statically proven** at every call site or rejected under `--verify` (`E0051` when statically violated, `E0054` when unproven).
   - Under default compilation (without `--verify`), statically violated contracts (`E0051`, `E0052`, `E0053`) are still **hard compile-time errors**; unproven obligations fall back to runtime checks via `ep_contract_fail(...)`, which immediately prints a structured diagnostic to `stderr` and aborts (`exit(1)`).
   - Every `ensures` clause is verified against every `return` path in the function using `result` and entry-state snapshots `old(expr)`. Statically proven postconditions and loop invariants are elided from generated C (`/* ensures proven statically */`); unproven ones remain runtime-checked.
2. **Modular Opaque-by-Default Verification**
   - Callers verify solely against a callee's **contract signature** (`requires`, `ensures`, `total`, `trusted`), never by peeking into or unfolding the callee's implementation body.
   - Changing a callee's body without altering its contract preserves caller proofs and hits the caller's verification cache.
   - Weakening a callee's `ensures` or strengthening its `requires` immediately invalidates every caller's cache fingerprint and forces re-verification.
3. **Totality & Termination (`total` / `It always finishes.`)**
   - Functions and methods marked `total` (or containing `It always finishes.` / `always finishes` / `never crashes`) must:
     - Contain no unresolved typed holes (`?`, `???`, `todo`, `to be decided`) (`E0056`).
     - Prove all division and modulo divisors non-zero (`E0056`).
     - Supply a termination measure (`decreases` / `Decreasing <expr>.`) for every `repeat while` loop (`E0055`), which is checked for non-negativity and strict decrease across iterations.
     - Only invoke pure built-ins, other `total` functions/methods, or `trusted external define` FFI declarations (`E0056`). Calling non-total user functions, untrusted external FFI functions, or impure/I/O built-ins is rejected statically.
4. **Proven Bounds-Check & Division-Check Elimination**
   - `get_list(xs, i)` / `set_list(xs, i, v)` checks are elided to direct array indexing (`((EpList*)xs)->data[i]`) **only** when the verifier proves both `i >= 0` and `i < length_list(xs)` along the enclosing CFG/path.
   - Integer `/` and `%` zero-divisor guards are elided to `ep_div_nonzero` / `ep_mod_nonzero` **only** when the verifier proves `divisor != 0` statically. (`LLONG_MIN / -1` overflow protection is preserved even in `ep_div_nonzero`.)
5. **Typed Holes Never Ship in Binaries**
   - Any unresolved typed hole (`?`, `???`, `todo`, `todo("hint")`, `to be decided`) emits `E0050` (with inferred expected type, in-scope locals, and active contracts in both human and `--diag-format=json` output) and halts compilation before C code generation.

---

## 2. Trusted Computing Base (TCB)

The soundness of any verified ErnosPlain binary depends on the correctness of the following components:

| Component | Files | Role in TCB |
|---|---|---|
| **Multilingual Normalizer & Frontend** | `src/i18n.rs`, `src/i18n_tables.rs`, `src/lexer.rs`, `src/parser.rs` (and self-hosted `ep_i18n.ep`, `ep_lexer.ep`, `ep_parser.ep`) | Canonicalizes 10 languages and Fluid Prose into the AST; preserves contract & totality clauses and spans. |
| **Type & Borrow Checker** | `src/type_check.rs`, `src/borrow_check.rs` (and `ep_check.ep`) | Enforces type safety, ownership/move rules, non-escaping borrows, and thread `Send` safety. |
| **MIR & Static Verifier** | `src/mir.rs`, `src/verifier.rs` (and `ep_verify_contracts` in `ep_check.ep`) | Lowers AST to typed CFG MIR, computes Polonius-style CFG liveness, and discharges contract, bounds, divisor, and totality obligations via path-sensitive interval + symbolic relational + list-length reasoning. |
| **Verification Cache** | `src/verify_cache.rs` | Pure-Rust FIPS 180-4 SHA-256 content-addressed cache under `.ernos_cache/verify/`. Computes per-declaration hashes over canonical AST + transitive callee contract/totality/FFI fingerprints. |
| **Optimizer & C Codegen** | `src/optimizer.rs`, `src/codegen.rs` (and `ep_optimizer.ep`, `ep_codegen.ep`) | Preserves contract boundaries (contracted functions are never blindly inlined), emits runtime contract checks, `old(...)` snapshots, and proven check elisions. |
| **C Runtime & Native Toolchain** | `runtime/ep_runtime.c` (embedded into `ep_runtime_gen.ep`), `clang` / `gcc`, OS kernel & libc | Implements GC heap, lists/maps/strings, `ep_contract_fail`, `ep_div_nonzero`, `ep_mod_nonzero`, threads, channels, and native machine-code lowering. |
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
2. A callee's contract fingerprint hashes **only** its interface: parameter names, `is_total`, `is_external`, `is_trusted`, canonical `requires` clauses, and canonical `ensures` clauses — **never** the callee's body.
3. Consequently:
   - Editing a callee's implementation body without changing its contract yields the exact same fingerprint → **safe cache hit** on callers.
   - Weakening a callee's `ensures`, strengthening its `requires`, flipping `total`, or changing a `trusted external define` axiom alters the callee's fingerprint → **deterministic cache miss** and mandatory re-verification of every affected caller.
4. Pass `--no-verify-cache` to bypass `.ernos_cache/` completely (e.g., for clean CI audits). `.ernos_cache/` is gitignored and contains only non-executable proof metadata (never cached C or object files).

---

## 5. Known Limitations & Non-Goals

The current static verifier is intentionally lightweight, deterministic, fast, and **zero-dependency** (no external SMT solver binary in the TCB):

- **Arithmetic Domain**: Static proofs cover path-sensitive integer intervals (`min`, `max`, `non-zero`), linear symbolic relations (`x + k`, `x - k`, `old(x)` deltas), list-length facts (`0 <= i < length_list(xs)`), and opaque callee contracts. Non-linear arithmetic (e.g., `x * x >= 0` for arbitrary unknown signed `x`, bit-level identities, or general quantified array invariants) is conservatively classified as `Unproven` (emitting `E0054` under `--verify`, or retaining a runtime check by default).
- **Loop Termination Depth**: Total functions require an explicit `decreases` measure on every `repeat while` loop and emit runtime non-negative + strict-decrease checks; mutual recursion termination across cyclic call graphs is not yet statically discharged.
- **Heap Aliasing & Concurrent Mutation**: List-length and interval facts are tracked per local variable and invalidated conservatively across reassignments. Concurrent mutation of shared mutable data through raw C FFI pointers is outside the static model (ErnosPlain's own channels and `Send` borrow checker prevent shared unsynchronized references in pure ErnosPlain code).
- **Floating-Point & Overflow**: Interval arithmetic targets 64-bit signed integers (`i64` / `long long`). Signed integer overflow wraps or relies on C toolchain semantics; `LLONG_MIN / -1` is explicitly guarded in `ep_div_nonzero`.
- **Self-Hosted `epc` Cache**: The self-hosted compiler (`epc`) implements the full static contract, totality, typed-hole, bounds-elision, div-elision, and JSON diagnostics pipeline, and currently runs full verification on each invocation (treating `--no-verify-cache` as a no-op).
- **Side Channels & Resource Exhaustion**: Memory exhaustion (OOM), stack overflow from deep recursion, and timing/cache side channels are out of scope.

---

## 6. Reporting Vulnerabilities

If you find a soundness bug in the verifier, borrow checker, bounds-check elision, cache invalidation, or runtime (`runtime/ep_runtime.c`), please report it privately using GitHub's **Security → Report a vulnerability** workflow on this repository.
