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
3. **Independently-Auditable Proof Kernel (`ErnosTT`), NIA, Overflow, Enum Induction, Framing & Optional SMT Bridge**
   - Every statically discharged verification obligation emits a structured `ProofCertificate` checked independently by the small trusted kernel (`src/proof_kernel.rs` and self-hosted `ep_proof_kernel.ep`, `--check-proofs`, `--emit-proofs`).
   - The proof kernel validates multi-variable Linear Integer Arithmetic (Fourier-Motzkin elimination with Farkas multipliers and integer GCD cuts), Non-Linear Integer Arithmetic (NIA: squares `x*x >= 0`, sign propagation, monotonicity), exact `i128`-checked 64-bit signed overflow proofs (`--check-overflow`, `E0057`), structural induction over recursive enums (`define choice`), mutable list framing (`set_list`/`append_list`/`pop_list`), finite IEEE-754 float intervals, quantifier instantiation/skolemization, symbolic relational chains, and lemma modus ponens — separating *proof search* (untrusted) from *proof checking* (small trusted kernel).
   - `--no-axioms` (`E0056`) forbids all body-less lemma axioms and `trusted external define` FFI axioms when a strict zero-axiom audit is required.
   - Optional external SMT-LIB2 export and solver cross-checking (`--emit-smt`, `--smt=auto|z3|cvc5|off` in `src/smt.rs` and `ep_smt.ep`) can discharge additional obligations outside the built-in fragment without adding any Rust crate dependencies.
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
6. **Proof-Carrying MIR Optimization & Full-CFG Machine-Code Translation Validation**
   - `src/mir_opt.rs` and `ep_mir.ep` (`--emit-mir-opt`) perform proof-backed check elision, ghost erasure, constant folding/propagation, dead-branch pruning, and dead-store/dead-block elimination, followed by independent MIR translation validation checking CFG well-formedness, ghost erasure, and proof backing for every elided check.
   - `src/machine_model.rs` and `ep_native.ep` (`--native --verify-native`) parse emitted ARM64 (AAPCS64) and x86-64 (System V AMD64) assembly and validate ghost erasure, non-zero division guards vs. proof-elided divisions, native bounds-check elision proofs, `--check-overflow` trap/elision proofs, full-CFG multi-path stack-height/ABI balance (catching untaken-branch stack leaks), 16-byte stack alignment, callee-saved register preservation, and symbolic/concrete return-value equivalence against verified MIR.
7. **Deterministic Zero-GC Ownership, Exclusive `mut borrow` & Static Leak-Freedom (`--no-gc` / `Without GC.`)**
   - Functions annotated with `nogc` / `Without GC.` (or whole programs compiled with `--no-gc`) run with **zero garbage collector roots** (`0` `ep_gc_push_root` calls) and **zero GC pauses**.
   - Both `ernos` and `epc` enforce exclusive `mut borrow` aliasing (`E0037` — rejecting aliased mutable borrows and mutations through immutable `borrow`), linear/affine ownership (`E0058` use-after-move, double-move, returning local borrows, and spawning/sending in zero-GC), and static leak-freedom (`E0059` — rejecting discarded fresh allocations or temporary allocations passed to non-consuming builtins).
   - Codegen emits deep recursive RAII destructors (`ep_nogc_drop_struct_*`, `ep_nogc_drop_enum_*`, `ep_nogc_drop_list_deep`, `ep_nogc_drop_map_deep`, `ep_nogc_drop_str`, `ep_nogc_drop_closure`, `ep_nogc_drop_cell`), and `main` verifies zero leaked allocations via `ep_nogc_assert_zero_leaks()` at program exit.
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
| **Type, Borrow & Ownership Checkers** | `src/type_check.rs`, `src/borrow_check.rs`, `src/ownership.rs` (and `ep_check.ep`) | Enforces HM let-polymorphism, associated types & `any <Trait>`, exclusive `mut borrow` (`E0037`), linear/affine ownership (`E0058`), static leak-freedom (`E0059`), NLL-guided deterministic drops, non-escaping borrows, and thread `Send` safety (`E0036`). |
| **Small Proof Kernel (`ErnosTT`)** | `src/proof_kernel.rs` (and `ep_proof_kernel.ep`) | Independently audits every `ProofCertificate` emitted by the verifier (`--check-proofs`); checks LIA Farkas/Fourier-Motzkin derivations, GCD cuts, NIA signs/squares/monotonicity, exact `i128` overflow bounds, float intervals, quantifier instantiation, and lemma modus ponens. |
| **MIR, Static Verifier & Translation Validators** | `src/mir.rs`, `src/verifier.rs`, `src/mir_opt.rs`, `src/machine_model.rs` (and `ep_mir.ep`, `ep_check.ep`, `ep_native.ep`) | Lowers AST to typed CFG MIR, discharges contracts/inductive loops/enum induction/framing/quantifiers/SCC termination/overflow, validates proof-carrying MIR optimizations, and runs full-CFG ARM64/x86-64 machine-model validation. |
| **Optional External SMT Bridge** | `src/smt.rs` (and `ep_smt.ep`) | Optional SMT-LIB2 exporter/driver (`--smt=z3|cvc5`, off by default when built-in kernel suffices). If enabled, the invoked external solver enters the TCB for SMT-discharged goals. |
| **Verification Cache** | `src/verify_cache.rs` (and SHA-256 cache in `ep_check.ep`) | Pure-Rust & self-hosted FIPS 180-4 SHA-256 content-addressed cache under `.ernos_cache/verify/`. Computes per-declaration hashes over canonical AST + transitive callee contract/totality/ghost/FFI fingerprints. |
| **Codegen & Native Backends** | `src/optimizer.rs`, `src/codegen.rs`, `src/native_codegen.rs`, `src/x86_64_codegen.rs` (and `ep_optimizer.ep`, `ep_codegen.ep`, `ep_native.ep`) | Erases ghost/lemma code, emits `ep_checked_*` overflow traps (when unproven under `--check-overflow`), `EpCell` mutable closures, `EpVTable_*` dynamic trait objects, deep recursive zero-GC RAII destructors, and proven check elisions. Native backends are cross-checked by `MachineModel`. |
| **C Runtime & Native Toolchain** | `runtime/ep_runtime.c` (embedded into `ep_runtime_gen.ep`), `clang` / `gcc`, OS kernel & libc | Implements GC heap with dynamic growable thread registry (>256 concurrent threads), `ep_nogc_*` deep deterministic allocator + leak assertion, `ep_checked_*` overflow traps, `EpCell`, `EpTraitObj`, lists/maps/strings, `ep_contract_fail`, `ep_div_nonzero`, `ep_mod_nonzero`, threads, and channels. |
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

## 5. Environmental & Trusted Computing Base (TCB) Boundaries

ErnosPlain's core verifier, proof kernel, MIR translation validator, and ARM64/x86-64 machine-model validator are **zero-dependency** pure Rust **and** self-hosted ErnosPlain (`epc`) with full dual-compiler parity (`tests/run_full_parity_gate.sh`). Rather than open compiler gaps, the items below draw the exact boundary between what Ernos verifies/tests directly versus what belongs to the underlying host OS, external toolchain, and physical hardware:

- **Higher-Degree Polynomial & Bit-Vector Arithmetic**: Built-in `ErnosTT` covers Linear Integer Arithmetic (multi-variable Fourier-Motzkin + Farkas multipliers + GCD cuts), Non-Linear Integer Arithmetic (squares `x*x >= 0`, sign propagation, monotonicity), exact `i128` signed 64-bit overflow checking (`--check-overflow`), structural enum induction, mutable list framing, finite IEEE-754 float intervals, midpoint divisions, and bounded quantifiers. Arbitrary higher-degree polynomial identities or bit-vector theorems are conservatively classified as `Unproven` (`E0054` under `--verify`) unless discharged via optional `--smt=z3|cvc5` or user-supplied proven lemmas (`--no-axioms` forbids body-less axioms).
- **Native Backend Scope**: Both `ernos` (`src/native_codegen.rs` / `src/x86_64_codegen.rs` + `src/machine_model.rs`) and `epc` (`ep_native.ep`) compile functions, arithmetic, comparisons, loops (`break`/`continue`), lists with native proven bounds-check elision, `--check-overflow` hardware traps/elisions, structs/fields/methods, enums/`check`, maps, and IEEE-754 floats directly to ARM64/x86-64 assembly with full-CFG `MachineModel` validation. Async coroutines, closures, threads/channels, and HTTP/TLS compile via the portable C backend.
- **Host OS Execution Boundary (Win32)**: macOS ARM64 and Linux (`x86_64`/`aarch64`) are live-verified end-to-end. Win32 `#ifdef _WIN32` paths in `runtime/ep_runtime.c` (header include ordering, native `SRWLOCK`/`CONDITION_VARIABLE`, dynamic growable thread registry, MSVC TLS & overflow fallbacks) are statically audited and hardened, but cannot be live-executed on macOS hosts because macOS lacks the Windows SDK and Win32 kernel; live Win32 runtime verification requires running the test suite on a Windows host or Windows CI runner.
- **Universal Compiler TCB Boundaries (Toolchain, OS Kernel & Silicon)**: As with every formally verified language/compiler (CompCert, Rust/Verus, Lean, Rattle), user-space compilers trust the layers beneath them:
  - *External `clang`/`gcc`, system assembler & linker*: Default C mode trusts `clang`/`gcc` to lower generated C faithfully; `--native --verify-native` shrinks this TCB by bypassing `clang`'s optimizer and validating emitted ARM64/x86-64 instructions directly via `MachineModel`, leaving only the system assembler/linker.
  - *Host OS kernel & `libc`*: Syscalls (`mmap`, `pthread_create`, file I/O, sockets), virtual memory isolation, memory exhaustion (OOM), and OS stack overflow from unbounded recursion depth are governed by the host OS kernel.
  - *CPU hardware & microarchitecture*: `MachineModel` verifies against the formal ISA specification (AAPCS64 / System V AMD64), not physical silicon errata, hardware bit flips, or microarchitectural timing/cache side channels (e.g., Spectre/Meltdown). Raw C pointers behind `trusted external define` FFI axioms likewise remain audited by the author.

---

## 6. Reporting Vulnerabilities

If you find a soundness bug in the verifier, proof kernel, MIR/machine-code translation validator, ownership/zero-GC pass, borrow checker, bounds-check elision, cache invalidation, or runtime (`runtime/ep_runtime.c`), please report it privately using GitHub's **Security → Report a vulnerability** workflow on this repository.
