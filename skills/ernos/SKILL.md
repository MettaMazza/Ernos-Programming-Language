---
name: ernos
description: Write, type-check, verify, translate, and compile ErnosPlain programs (Classic syntax, Fluid English Prose, and 10 natural languages) using both the Rust compiler (`ernos`) and self-hosted compiler (`epc`).
---

# ErnosPlain Programming Language Skill

ErnosPlain compiles human-readable prose (and classic Python-like syntax) to standalone native binaries via C or direct ARM64/x86-64 machine code, with static type inference, borrow checking, deterministic zero-GC ownership (`--no-gc` / `Without GC.`), contracts, ghost lemmas, quantifiers, independent `ErnosTT` proof auditing, MIR & machine-code translation validation, totality checking, typed holes, and 10 natural languages.

## 1. Choosing Syntax Style

You can freely write **Classic ErnosPlain**, **Fluid English Prose**, or any of the **10 supported natural languages** (`en`, `es`, `zh`, `hi`, `pt`, `fr`, `ar`, `de`, `ja`, `ru`).

### Classic ErnosPlain
```ernos
define add with a as Int and b as Int returning Int:
    requires a >= 0
    requires b >= 0
    ensures result >= a
    return a + b

define main:
    display add(20 and 22)
    return 0
```

### Fluid English Prose
```ernos
Total to sum_positive with xs as List of Int:
    It requires that length_list(xs) >= 1.
    It guarantees that the result >= 0.
    Set acc to 0.
    Set i to 0.
    While i < length_list(xs):
        Maintaining i >= 0.
        Maintaining acc >= 0.
        Decreasing length_list(xs) - i.
        Set v to get_list(xs and i).
        If v > 0:
            Set acc to acc + v.
        Set i to i + 1.
    Give back acc.

To start:
    Set nums to [10, 20, 30].
    Say sum_positive(nums).
    Give back 0.
```

> **Prose Pitfalls to Avoid**:
> - Initialize variables with `Set x to 0.` or `Let x be 0.` (not `Start x at 0.`).
> - Function parameters use `with` / `of` / `for` (`To foo with x as Int and y as Int returning Int:`), NOT `given` or `->` (`given` starts a closure: `given x: x * 2`).
> - Arguments in function calls can be separated by `and` or `,`: `safe_div(42 and 7)` or `safe_div(42, 7)`.

## 2. 10-Language Multilingual Support

Declare a file's language on line 1 (or pass `--lang <code>`):

| Code | Language | Line-1 Header |
|---|---|---|
| `en` | English (default) | *(none required)* |
| `es` | Spanish | `Idioma: español.` |
| `zh` | Chinese (Mandarin) | `语言: 中文。` |
| `hi` | Hindi | `भाषा: हिंदी।` |
| `pt` | Portuguese | `Idioma: português.` |
| `fr` | French | `Langue: français.` |
| `ar` | Arabic | `اللغة: العربية.` |
| `de` | German | `Sprache: deutsch.` |
| `ja` | Japanese | `言語: 日本語。` |
| `ru` | Russian | `Язык: русский.` |

Convert any `.ep` file into localized prose and verify AST round-trip fidelity:
```bash
ernos to-prose app.ep --lang es -o app_es.ep --verify
epc   to-prose app.ep --lang ja -o app_ja.ep --verify
```

## 3. Agent CLI Workflow (Fast Iteration)

1. **Fast machine-readable check (no C compile)**:
   ```bash
   ernos --check --diag-format=json app.ep
   epc   --check --diag-format=json app.ep
   ```
   Returns JSON with `schema_version: 1`, `ok`, `diagnostics` (file, line, col, code, message, hint), `holes`, and `verification` stats.

2. **Strict static verification, proof kernel audit & MIR/SMT inspection**:
   ```bash
   ernos --verify --verify-report --check-proofs app.ep
   ernos --verify --emit-proofs app.ep        # dump ErnosTT proof certificates
   ernos --verify --emit-mir-opt app.ep       # proof-carrying MIR optimizer + translation validation
   ernos --verify --emit-smt app.ep           # export SMT-LIB2 obligations
   ernos --verify --smt=auto app.ep           # optional z3/cvc5 solver bridge (auto|z3|cvc5|off)
   ```
   Rejects any unproven precondition, postcondition, assertion, or loop invariant (`E0054`) and reports proven obligations, cache hits, elided bounds checks, elided division checks, and elided contracts.

3. **Formal ARM64 / x86-64 native verification**:
   ```bash
   ernos --native --verify --verify-native app.ep
   ```
   Compiles directly to ARM64 (AAPCS64) or x86-64 (System V) assembly and formally validates ghost erasure, division guards/elisions, stack/ABI invariants, and MIR return-value equivalence via `MachineModel`.

4. **Deterministic Zero-GC Ownership Mode (`--no-gc` / `Without GC.`)**:
   ```bash
   ernos --no-gc --verify --asan app.ep
   epc   --no-gc --verify --asan app.ep
   ```
   Compiles with **0 GC roots**, linear/affine move checking (`E0058`), deterministic RAII drops (`ep_nogc_drop_*`), and exit-time `ep_nogc_assert_zero_leaks()`.

5. **Inspect Typed CFG MIR + Polonius-style Liveness**:
   ```bash
   ernos --emit-mir app.ep
   ```

6. **Compile & run unit tests**:
   ```bash
   ernos test app.ep
   ```

7. **Use typed holes for incremental synthesis**:
   Place `?`, `???`, `todo`, `todo("describe what goes here")`, or `to be decided` in any expression position and run `ernos --check --diag-format=json file.ep` to inspect the inferred `expected_type`, in-scope `locals`, and active `contracts` at each hole (`E0050`).

## 4. Key Built-ins & Types

- Primitives: `Int` (`Number`), `Float` (`Decimal`), `Bool` (`Flag`), `Str` (`Text`).
- Collections: `List<T>` / `List of T` (`[1, 2, 3]`, `create_list()`, `append_list`, `get_list`, `set_list`, `length_list`), `Map<K, V>` (`{"a": 1}`, `create_map()`, `map_insert`, `map_get_val`, `map_contains`).
- Custom types: `define structure Point:` / `A Point has an x (Number) and a y (Number).`, `define choice Option:` / `An Option can be Some with value (Number), or None.`, `define trait ...`, `implement ... for ...`.
- Concurrency: `channel`, `spawn`, `send ... to ...`, `receive from ...`, `async define`, `await`.
- See `skills/ernos-contracts/SKILL.md` for full contract verification, totality, FFI trust boundaries, and bounds-check elision patterns.
