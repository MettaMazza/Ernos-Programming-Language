<p align="center">
  <h1 align="center">Ernos Programming Language</h1>
  <p align="center">A compiled language with plain-prose syntax in 10 world languages, formal static verification (`ErnosTT` proof kernel, inductive loops, ghost lemmas, quantifiers, ARM64/x86-64 machine-code validation), deterministic zero-GC ownership (`--no-gc`), C-level performance — and a compiler that compiles itself all the way down to a Rust-free, clang-only bootstrap.</p>
</p>

<p align="center">
  <a href="#"><img src="https://img.shields.io/badge/Version-1.0.0-blue.svg" alt="Version"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-Apache_2.0-blue.svg" alt="License: Apache-2.0"></a>
  <a href="#the-test-matrix"><img src="https://img.shields.io/badge/Rust_tests-114%2F114-brightgreen.svg" alt="Rust tests 114/114"></a>
  <a href="#the-test-matrix"><img src="https://img.shields.io/badge/Rust_suite-84%2F84-brightgreen.svg" alt="Rust suite 84/84"></a>
  <a href="#formal-verification-proof-kernel--zero-gc-ownership"><img src="https://img.shields.io/badge/Verification_gates-60%2F60-brightgreen.svg" alt="Verification gates 60/60"></a>
  <a href="#self-hosting--the-bootstrap"><img src="https://img.shields.io/badge/Self--hosted_parity-55%2F55-brightgreen.svg" alt="Self-hosted parity 55/55"></a>
  <a href="#self-hosting--the-bootstrap"><img src="https://img.shields.io/badge/Compile--error_gate-12%2F12-brightgreen.svg" alt="Rejection gate 12/12"></a>
  <a href="#self-hosting--the-bootstrap"><img src="https://img.shields.io/badge/Bootstrap-clang--only-success.svg" alt="Clang-only bootstrap"></a>
  <a href="#self-hosting--the-bootstrap"><img src="https://img.shields.io/badge/Fixpoint-byte--identical-success.svg" alt="Byte-identical fixpoint"></a>
  <a href="docs/MULTILINGUAL.md"><img src="https://img.shields.io/badge/Languages-10_world_languages-informational.svg" alt="10 World Languages"></a>
  <a href="#platform-support"><img src="https://img.shields.io/badge/Platform-macOS%20%7C%20Linux-blueviolet.svg" alt="Platform"></a>
</p>

---

## What is Ernos?

Ernos is a **compiled, statically-typed, memory-safe programming language** that reads like plain English — from classic indented blocks all the way to **Fluid Prose English** sentences and paragraphs with zero colons, zero indentation, and no boilerplate `main`. It compiles to optimized native binaries via C with performance equivalent to hand-written C code.

```ernos
# Fluid Prose English — zero colons, zero indentation, implicit main
A Pastry has a name as Text, a price as Number, and a stock as Number.

To sell on a Pastry with qty as Number returning Number.
If my stock is below qty, give back 0.
Decrease my stock by qty.
Give back qty * my price.
Done.

Remember croissant is a new Pastry with name "Croissant", price 350, and stock 6.
Let total be ask croissant to sell with 2.
Say "Total: " joined with total joined with " cents (" joined with croissant's stock joined with " left)".
```

Classic indented-colon syntax remains 100% supported alongside Fluid Prose:

```ernos
define factorial with n as Int returning Int:
    if n < 2:
        return 1
    return n * factorial(n - 1)

define main:
    display "Factorial of 20:"
    display factorial(20)
    return 0
```

**No curly braces. No noise.** Write natural Fluid Prose or clean indented blocks — in **English or any of 10 major world languages** — and compile through the exact same type checker, borrow checker, optimizer, and native C backend in both `ernos` and `epc`.

### 🌍 Multilingual ErnosPlain — Code Natively in 10 World Languages

ErnosPlain supports **English (`en`), Spanish (`es`), Mandarin Chinese (`zh`), Hindi (`hi`), Portuguese (`pt`), French (`fr`), Arabic (`ar`), German (`de`), Japanese (`ja`), and Russian (`ru`)** — with **full Unicode identifiers**, localized punctuation & digits (`。`, `।`, `،`, `０-９`, `०-९`, `٠-٩`), **zero-header automatic script detection** for non-Latin scripts, **cross-language module imports** (e.g., Spanish importing Chinese, Russian, and English modules into one native binary), and **AST-verified cross-language translation**:

```ernos
# Mandarin Chinese — zero header needed, native Unicode identifiers & fullwidth punctuation/digits
结构 商品 拥有 名称 (文本)，单价 (整数) 和 库存 (整数)。
开始。
设 龙井茶 为 新建 商品 带 名称 是 "西湖龙井"，单价 是 ２００ 和 库存 是 ５。
显示 f"{龙井茶.名称}: {龙井茶.单价} 分 (库存 {龙井茶.库存})"。
返回 ０。
结束。
```

```bash
# List all 10 supported languages (both compilers)
ernos --list-languages && ./epc --list-languages

# Compile & run any native multilingual example (ernos == epc byte-identical)
ernos examples/multilingual/es_tienda.ep && ./examples/multilingual/es_tienda
./epc examples/multilingual/zh_shop.ep && ./examples/multilingual/zh_shop

# Losslessly translate any ErnosPlain file or project into any of the 10 languages (either compiler!)
ernos to-prose examples/bakery.ep --lang es -o bakery_es.ep --verify
./epc to-prose examples/bakery.ep --lang hi -o bakery_hi.ep --verify

# Format Classic or Fluid Prose code in any of the 10 languages
ernos format examples/bakery.ep --check
ernos format examples/bakery.ep --prose --lang fr --stdout
```

### ✨ Core Language, Safety & Tooling Highlights (100% Parity in `ernos` & `epc`)

- **Generics, HM Let-Polymorphism & Dynamic Trait Objects**: `A Box<T> has value as T.`, `An Option<T> can be Some with value as T or None.`, unannotated polymorphic helpers (`define id with x: return x`), trait associated types (`type Item` / `type Item is Int`), dynamic trait objects (`any <Trait>` / `dyn <Trait>` with generated `EpVTable_*` fat-pointer dispatch), and mutable closure capture cells (`EpCell`).
- **Map Literals & Typed Maps**: `Let prices be {"bread": 700, "pastry": 425}.`, `{}`, `Map<Text, Number>`, with compile-time key/value homogeneity checks.
- **Match Guards, Or-Patterns & Shared Exhaustiveness**: `When Sale with amt if amt > 500`, `When Sale with amt where amt > 100`, `When Ping or Pong`, `When 1 or 2 or 3`, `When "yes" or "y"`, with guard fallthrough and non-exhaustive warnings in both compilers.
- **Module `private` Visibility Encapsulation**: `private To helper`, `private A Secret` (and localized `Privado`, `私有`, `निजी`, `Privé`, `خاص`, `Privat`, `非公開`, `Приватный`) — collision-free per-module mangling plus compile-time rejection of external access.
- **UTF-8 Text Runtime, Localized Diagnostics & Dual LSP**: `utf8_length`, `byte_length`, `utf8_substring`, `utf8_char_at`, `utf8_codepoint_at`, `utf8_from_codepoint`, UTF-8 case-folding & trimming, localized 10-language error carets, 10-language VS Code TextMate grammar, and JSON-RPC 2.0 LSP servers in **both** `ernos lsp` and self-hosted `epc --lsp`.
- **Non-Lexical Lifetimes (NLL) & Exclusive `mut borrow`**: Borrows expire after their last read, shared `borrow` auto-derefs cleanly, and exclusive `mut borrow` aliasing/mutation rules (`E0037`) are enforced in **both** `ernos` and self-hosted `epc`.

### 🔬 Formal Verification, Proof Kernel & Zero-GC Ownership

ErnosPlain pairs plain-prose readability with a **zero-dependency formal verification stack** (see [`THREAT_MODEL.md`](THREAT_MODEL.md) and [`skills/ernos-contracts/SKILL.md`](skills/ernos-contracts/SKILL.md)):

```ernos
Lemma to positive_add with a as Int and b as Int:
    It requires that a > 0.
    It requires that b > 0.
    It guarantees that a + b > 0.

Total to binary_search with xs as List of Int and target as Int returning Int:
    Without GC.
    It requires that length_list(xs) >= 1.
    It guarantees that the result >= -1.
    Set lo to 0.
    Set hi to length_list(xs) - 1.
    While lo <= hi:
        Maintaining lo >= 0.
        Maintaining hi < length_list(xs).
        Decreasing hi - lo.
        Set mid to lo + (hi - lo) / 2.
        Set v to get_list(xs and mid).      # bounds check statically elided!
        If v == target:
            Return mid.
        If v < target:
            Set lo to mid + 1.
        Else:
            Set hi to mid - 1.
    Return -1.

Total to first_ratio with xs as List of Int returning Int:
    Without GC.
    It requires that length_list(xs) >= 1.
    It requires that for every v in xs satisfies v > 0.
    It guarantees that the result >= 0.
    Set first to get_list(xs and 0).
    Ghost let witness be first.             # 100% erased in compiled output
    By positive_add(first and 1).           # 100% erased; discharges proof
    Assert that first + 1 > 0.              # proven statically & elided
    Return 100 / first.                     # proven non-zero -> ep_div_nonzero
```

- **Independently-Auditable Proof Kernel (`ErnosTT`) in Both `ernos` & `epc`**: `src/proof_kernel.rs` and `ep_proof_kernel.ep` audit every `ProofCertificate` (`--emit-proofs`, `--check-proofs`) covering LIA (Fourier-Motzkin + Farkas multipliers + GCD cuts), NIA (squares, signs, monotonicity), exact `i128` signed 64-bit overflow (`--check-overflow`, `E0057`), structural enum induction, mutable list framing, finite IEEE-754 float intervals, quantifier instantiation, and `--no-axioms` (`E0056`). Optional SMT-LIB2 export and `z3`/`cvc5` bridge via `--emit-smt` and `--smt=auto|z3|cvc5|off` in both compilers.
- **Ghost Code, Lemmas, Quantifiers, Inductive Loops & Mutual-Recursion Termination**: `Ghost`/`Lemma`/`By`/`Ghost let`/`Assert that`, `forall`/`exists` (`for every` / `there exists` / `satisfies`), inductive loop-invariant preservation (`E0053`/`E0054`), Tarjan SCC mutual-recursion termination (`E0055`), ghost-call separation (`E0056`), and 100% zero-byte ghost erasure across MIR, C, native assembly, and self-hosted `epc` — all localized across all 10 world languages.
- **Proof-Carrying MIR Optimizer & Full-CFG Machine-Code Validator (Both Compilers)**: `src/mir_opt.rs`/`ep_mir.ep` (`--emit-mir-opt`) validate check elision and ghost erasure; `src/machine_model.rs`/`ep_native.ep` (`--native --verify --verify-native`) validate ARM64 & x86-64 structs, enums, floats, native bounds-check elision, `--check-overflow` hardware traps/elisions, and full-CFG multi-path stack/ABI balance.
- **Deterministic Zero-GC Deep Recursive RAII & Static Leak-Freedom (`--no-gc` / `Without GC.`)**: Enforces exclusive `mut borrow` (`E0037`), linear/affine moves (`E0058`), static leak-freedom (`E0059`), deep recursive destructors (`ep_nogc_drop_struct_*`, `ep_nogc_drop_enum_*`, `ep_nogc_drop_list_deep`, `ep_nogc_drop_map_deep`, `ep_nogc_drop_str`, `ep_nogc_drop_closure`, `ep_nogc_drop_cell`), and exit-time `ep_nogc_assert_zero_leaks()` (verified ASan/UBSan-clean in both `ernos` and `epc`, alongside a dynamic growable >256-thread GC registry).
- **Typed Holes & Opaque SHA-256 Verification Cache**: Unresolved holes (`?`, `???`, `todo("hint")`, `to be decided`) emit structured `E0050` diagnostics in `--diag-format=json` with inferred expected types, locals, and active contracts; `.ernos_cache/verify/` caches per-function proofs keyed by callee contract fingerprints in **both** `ernos` and `epc`.

See [`docs/MULTILINGUAL.md`](docs/MULTILINGUAL.md) and [`examples/multilingual/`](examples/multilingual/) for all 9 non-English native demos and the complete language guide.

### The headline: Ernos compiles itself, with no Rust in the loop

Ernos ships **two** complete compilers for the same language:

- **`ernos`** — the reference compiler, written in Rust (zero external crate dependencies).
- **`epc`** — the self-hosted compiler, **written entirely in Ernos** (`ep_i18n.ep`, `ep_i18n_tables.ep`, `ep_lexer.ep`, `ep_parser.ep`, `ep_proof_kernel.ep`, `ep_mir.ep`, `ep_smt.ep`, `ep_check.ep`, `ep_optimizer.ep`, `ep_codegen.ep`, `ep_native.ep`, `ep_lsp.ep`, `ep_emit_prose.ep`, `ep_runtime_gen.ep`, `epc.ep`).

`epc` compiles **every one of the 55 runnable primary test programs**, passes all **14/14 Fluid Prose ASan/UBSan parity & diagnostic tests**, rejects **all 12** compile-error tests through its own semantic checker, and — compiling its own source — reaches a **byte-identical fixpoint** (`gen2 == gen3`). A frozen C snapshot (`bootstrap/epc_bootstrap.c`) means the whole toolchain rebuilds from **clang alone** — no Rust, no `cargo`, no bootstrap chicken-and-egg. This is verified end-to-end on every change, **with zero disclosed caveats**.

> `clang bootstrap/epc_bootstrap.c -o epc && ./epc epc.ep` → a working compiler that recompiles itself and passes the full suite.

### See the whole language in one program

- [`examples/bakery.ep`](examples/bakery.ep) — **The Plainville Bakery** — exercises every major feature in ~300 lines of classic plain English: structs + methods, traits, enums + pattern matching, `try`/Result error handling, closures, a custom iterator, async ovens on the event loop, spawned worker threads with channels, floats, f-strings, maps, file I/O, SHA-256 receipts, and insertion sort.
- [`examples/bakery_prose.ep`](examples/bakery_prose.ep) — **The Plainville Bakery (Fluid Prose Edition)** — zero colons, zero indentation, pure Inform 7–style English sentences and paragraphs (structs, enums, flat `Check`/`When`/`Otherwise`/`Done`, possessives, lists, loops, string ops, file I/O, and implicit `main`).
- [`examples/starlight_citadel.ep`](examples/starlight_citadel.ep) — **Starlight Citadel** — a full 3-floor procedural mobile HTML roguelike RPG web server written in 100% Fluid Prose English (turn-based telegraphed combat, spells, relics, shop, shrines, traps, bosses, and live `/source` viewer; runs on port `8765` for instant play from a phone browser).

```bash
./target/release/ernos examples/bakery_prose.ep && ./examples/bakery_prose
./epc examples/bakery_prose.ep && ./examples/bakery_prose
```

Both compilers produce **byte-identical output** for both demos.

```ernos
define sell on Pastry with qty as Int returning Outcome:
    if qty < 1:
        return Refused with "you have to buy at least one"
    if qty > self.stock:
        return Refused with "not enough in the case"
    set self.stock to self.stock - qty
    return Sold with self.price_cents * qty
```

---

## Why Ernos?

| Feature | Ernos | Rust | Java | Python |
|---------|-------|------|------|--------|
| **Readability** | ✅ Plain English | ❌ Symbolic | ❌ Verbose | ✅ Clean |
| **Type Safety** | ✅ Inferred + checked | ✅ Full | ✅ Full | ❌ Dynamic |
| **Memory Safety** | ✅ GC + ownership checks | ✅ Ownership | ⚠️ GC only | ❌ GC only |
| **Performance** | ✅ C-level | ✅ C-level | ⚠️ JVM overhead | ❌ Interpreted |
| **Compile Target** | Native binary | Native binary | JVM bytecode | Interpreted |
| **Self-Hosting** | ✅ | ✅ | ❌ | ❌ |

### Performance

Ernos compiles to C, then to a native binary via `clang -O2`. The generated code has no interpreter overhead, and numeric functions whose parameters are declared `Int`/`Float`/`Bool` pay **zero** GC bookkeeping — the compiler proves they can't touch the heap and strips the root registration entirely.

Measured on Apple Silicon (`fib(35)`, naive doubly-recursive):

| | user time |
|---|---|
| Ernos (`ernos fib.ep`) | **0.03 s** |
| C (`clang -O2 fib.c`) | **0.03 s** |

---

## Features

### 🛡️ Compile-Time Safety
- **HM let-polymorphism & unification** — unannotated helper functions and local closures generalize polymorphically (`define id with x: return x`) alongside explicit `<T>` generics, trait associated types (`type Item`), and dynamic trait objects (`any <Trait>`)
- **Enforced type checking** — declared return types, list-element types, associated type bindings, and undefined names are hard errors that stop compilation
- **Ownership, exclusive `mut borrow` & static leak-freedom** — use-after-move (`E0058`), aliased `mut borrow` or mutating through immutable `borrow` (`E0037`), returning a borrow of a local, and discarded/leaked zero-GC allocations (`E0059`) are rejected statically in both `ernos` and `epc`
- **Send/Sync safety** — borrowed references cannot be sent to spawned threads (`E0036`)

```ernos
define halve with n as Int returning Int:
    return "half"           # ✗ REJECTED: returns Str, but Int is declared

define main:
    set xs to [1, "two", 3] # ✗ REJECTED: list elements have conflicting types
    display mystery          # ✗ REJECTED: undefined name
    return 0
```

### ⚡ Performance
- Compiles to C, then to native binary via `clang -O2`
- Constant folding and dead code elimination at AST level
- Release mode: `clang -O3 -flto` (via `--release` flag)

### 📦 Standard Library (24 modules)

| Module | Description |
|--------|-------------|
| `string` | String functions, StringBuilder, formatting |
| `collections` | HashMap, HashSet, Stack, Queue, PriorityQueue |
| `fs` | File I/O, directories, path utilities |
| `net` / `http` | TCP sockets, HTTP client/server |
| `json` | JSON parsing and generation |
| `csv` | CSV parsing and generation |
| `datetime` | Timestamps, formatting, arithmetic |
| `crypto` | SHA256, MD5, SHA1, base64, UUID, random |
| `regex` | POSIX regex matching, find, replace, split |
| `sync` | Mutex, RWLock, Atomic, Barrier, Semaphore |
| `os` | Environment, process info, system commands |
| `test` | Assertions, test suites, test runner |
| `log` | Structured logging with levels and timestamps |
| `math` | Mathematical functions |
| `sort` | Sorting algorithms |
| `sql` | SQLite database bindings |
| `gui` | GUI via raylib |
| `hash` | Hashing utilities |
| `toml` | TOML config file parsing |
| `static_server` | Static file serving over HTTP |
| `websocket` | WebSocket protocol implementation |
| `select` | I/O multiplexing |
| `structured` | Structured concurrency (task groups, timeouts) |

### 🔌 FFI Bridge Libraries (29 bindings)

Pre-built bindings for C libraries via `ep_dlopen`/`ep_dlsym`/`ep_dlcall`:

`raylib` · `sdl2` · `ncurses` · `cairo` · `libpng` · `stb_image` · `stb_truetype` · `miniaudio` · `libsndfile` · `curl` · `openssl` · `libsodium` · `zlib` · `sqlite` · `jansson` · `expat` · `pcre` · `libgit2` · `libuv` · `lmdb` · `termbox2` · `portmidi` · `freetype` · `lua` · `mongoose` · `mosquitto` · `libnotify` · `libusb` · `chipmunk`

> **Note:** Stdlib modules are written in ErnosPlain and call into the compiler's C runtime. They require the corresponding C runtime functions to be available.

### 🔧 Developer Tools

| Tool | Command | Description |
|------|---------|-------------|
| **Compiler** | `ernos program.ep [--lang <code>]` | Compile to native binary (auto-detects or overrides source language) |
| **Languages** | `ernos --list-languages` | Show all 10 supported ErnosPlain languages (also `./epc --list-languages`) |
| **Prose Converter** | `ernos to-prose <file\|dir> [--lang <code>] --verify` | AST-driven Classic → Fluid Prose & cross-language translator (`-o`, `--in-place`, `--dry-run`, `--verify`) |
| **Emitter** | `ernos emit file.ep --prose [--lang <code>]` | Emit Multilingual Fluid Prose (`--prose --lang`), Python (`--python`), JS (`--js`), or C (`--c`) |
| **REPL** | `ernos --repl` | Interactive evaluation with session state |
| **Formatter** | `ernos format file.ep` | Auto-format source code |
| **Checker** | `ernos --check [--diag-format=json] file.ep` | Full static validation (types, borrows, contracts, typed holes) without code generation |
| **Strict Verifier** | `ernos --verify --check-proofs [--check-overflow] [--no-axioms] [--verify-report] file.ep` | Strict static contract/NIA/overflow (`E0057`)/enum-induction/framing/SCC proof + independent `ErnosTT` `ProofKernel` audit (also `epc`) |
| **Proofs & SMT** | `ernos --verify --emit-proofs --emit-smt [--smt=auto] file.ep` | Dump audited `ErnosTT` proof certificates and SMT-LIB2 VCs (optional `z3`/`cvc5` bridge; also `epc`) |
| **MIR & Opt Validator** | `ernos --emit-mir` / `ernos --verify --emit-mir-opt file.ep` | Inspect typed CFG MIR, Polonius liveness, and validated proof-carrying MIR optimizations (also `epc`) |
| **Zero-GC Mode** | `ernos --no-gc --verify [--asan] file.ep` | Deterministic exclusive `mut borrow` (`E0037`), linear/affine ownership (`E0058`), static leak-freedom (`E0059`), 0 GC roots, deep recursive RAII drops, exit leak assertion (also `epc --no-gc`) |
| **Test Runner** | `ernos test file.ep` | Run tests (also `epc test`) |
| **Builtins** | `ernos --list-builtins` | Show all built-in functions |
| **Debug** | `ernos file.ep --debug` | Compile with `-O0 -g` |
| **Release** | `ernos file.ep --release` | Compile with `-O3 -flto` |
| **ASAN** | `ernos file.ep --asan` | Compile with AddressSanitizer (also `epc --asan`) |
| **WASM** | `ernos file.ep --wasm` | Compile to WebAssembly |
| **Native + Verify** | `ernos file.ep --native [--verify --verify-native --check-overflow]` | Direct ARM64/x86-64 assembly (structs, enums, floats, lists, bounds/overflow elision) + full-CFG `MachineModel` translation validation (also `epc --native --verify-native`) |
| **LSP** | `ernos --lsp` / `epc --lsp` | Zero-dependency JSON-RPC 2.0 Language Server Protocol in both `ernos` and self-hosted `epc` |
| **Doc Gen** | `ernos doc file.ep -o api.md` | Generate API documentation from doc comments |
| **Bind** | `ernos bind header.h` | Generate .ep bindings from C headers |
| **Transpile** | `ernos transpile file.py` | Translate Python/C/JS/Go/Rust/Ruby/Java/TS to EP |

`--native` supports functions, arithmetic, comparisons, loops (`break`/`continue`), structs/fields/methods, enums/`check`, lists with native proven bounds-check elision, `--check-overflow` hardware traps/elisions, maps, and IEEE-754 floats on ARM64 and x86-64 (async coroutines, closures, threads/channels, and HTTP/TLS compile via the portable C backend). It links against the shared C runtime, so a system assembler/linker and Clang or GCC are required.

### 🌍 Platform Support
- **macOS** (ARM64 + x86_64) — primary development platform (live-verified)
- **Linux** (x86_64 + aarch64, GCC or Clang) — supported (live-verified)

> **Environmental / TCB Boundary Note:** Win32 `#ifdef _WIN32` paths in `runtime/ep_runtime.c` (including native `SRWLOCK`/`CONDITION_VARIABLE`, dynamic growable thread registry, and MSVC TLS/overflow fallbacks) are statically audited and hardened, but live Windows `.exe` execution requires a Windows host/runner (cannot run natively on macOS). See [`THREAT_MODEL.md`](THREAT_MODEL.md) for the complete Trusted Computing Base (TCB) specification.

---

## Quick Start

### Prerequisites
- A C compiler (`clang` or `gcc`)
- Rust (for building the bootstrap compiler)

### Build
```bash
git clone https://github.com/MettaMazza/Ernos-Programming-Language.git
cd Ernos-Programming-Language
cargo build --release
```

### Hello World
```ernos
# hello.ep
define main:
    display "Hello from Ernos!"
    return 0
```

```bash
./target/release/ernos hello.ep
./hello
# Output: Hello from Ernos!
```

### Typed Functions
```ernos
define add with a as Int and b as Int returning Int:
    return a + b

define greet with name as Str:
    display concat("Hello, " and name)
    return 0

define main:
    display add(10 and 20)      # 30
    set ok to greet("World")    # Hello, World
    return 0
```

### Concurrency
```ernos
define worker with id as Int and ch:
    send id * 10 to ch
    return 0

define main:
    set ch to channel
    spawn worker(1 and ch)
    spawn worker(2 and ch)

    set a to receive from ch
    set b to receive from ch
    display f"Total: {a + b}"
    return 0
```

### Structs & Methods
```ernos
define structure User:
    field name as Str
    field age as Int

define greet on User:
    display concat("Hi, I'm " and self.name)
    return 0

define main:
    set user to create User:
        name is "Alice"
        age is 30
    set ok to user.greet()
    return 0
```

### Enums & Pattern Matching
```ernos
define choice Shape:
    variant Circle with radius as Int
    variant Rect with width as Int and height as Int

define area with s as Shape returning Int:
    check s:
        if Circle with r:
            return r * r * 3
        if Rect with w and h:
            return w * h

define main:
    set c to Circle with 5
    display f"Area: {area(c)}"
    return 0
```

### Namespace Imports
```ernos
import "math" as m

define main:
    set result to m_absolute(-42)
    display result    # 42
    return 0
```

### Dynamic Library Loading (FFI)
```ernos
define main:
    set lib to ep_dlopen("libm.dylib")
    set abs_fn to ep_dlsym(lib and "abs")
    set result to ep_dlcall1(abs_fn and -42)
    display result    # 42
    set _ to ep_dlclose(lib)
    return 0
```

### Cross-Language Transpilation
```bash
# Translate existing code from other languages into ErnosPlain
ernos transpile script.py -o script.ep     # Python → ErnosPlain
ernos transpile program.c -o program.ep    # C → ErnosPlain
ernos transpile app.js -o app.ep           # JavaScript → ErnosPlain
ernos transpile main.go -o main.ep         # Go → ErnosPlain
ernos transpile lib.rs -o lib.ep           # Rust → ErnosPlain
ernos transpile App.java -o App.ep         # Java → ErnosPlain
ernos transpile app.ts -o app.ep           # TypeScript → ErnosPlain
ernos transpile script.rb -o script.ep     # Ruby → ErnosPlain

# Generate .ep bindings from C headers
ernos bind /usr/include/math.h -o math_bindings.ep
```

---

## Architecture

```
Source (.ep) — English or any of 10 world languages (Classic or Fluid Prose)
    ↓
  i18n Normalizer → Lexer → Tokens → Parser → AST
    ↓
  Type Checker (HM let-polymorphism, assoc types, any<Trait>, typed holes E0050) — hard errors
    ↓
  Borrow & Zero-GC Ownership Checker (NLL + mut borrow E0037 + linear/affine E0058 + leak-free E0059) — hard errors
    ↓
  Typed CFG MIR → Static Verifier (NIA, --check-overflow E0057, inductive loops, enum induction, framing, floats, Tarjan SCCs, --no-axioms, SHA-256 cache)
    ↓                  ↘ ProofKernel (ErnosTT Farkas/LIA/GCD/NIA/overflow audit) + optional SMT-LIB2 bridge
    ↓
  Proof-Carrying MIR Optimizer & Translation Validator (ghost erasure, proven check elision)
    ↓
  ├── C Codegen (deep recursive 0-GC RAII or generational GC, EpCell, EpVTable) → Clang -O2 → Native binary
  └── Native ARM64 / x86-64 Codegen → Full-CFG MachineModel Validator (--verify-native) → Native binary
```

> **Note:** Both `ernos` and self-hosted `epc` implement this full pipeline, and `--verify --check-proofs` independently audits every emitted proof certificate through `ErnosTT` before code generation.

### Reference compiler (Rust) — `61,544` lines across 39 modules (zero external crate dependencies)

| File | Lines | Description |
|------|-------|-------------|
| `src/i18n.rs` | 1,501 | Multilingual pre-lexer normalizer (header + zero-header script detection, localized digits/punctuation, context-aware disambiguation, f-string recursion, O(1) English fast path) |
| `src/i18n_tables.rs` | 3,068 | Generated from `i18n/languages.json` via `tools/gen_i18n.py` — 10 languages, 1,426 rules, full emit vocabularies (incl. contracts, ghost/lemma, quantifiers, `Without GC.`, `mut borrow`, `any <Trait>`, `type`) |
| `src/lexer.rs` | 1,100 | Tokenizer with Unicode identifiers, `..` ranges, indentation, blank-line paragraphs, possessives, sentence periods, contextual aliases |
| `src/parser.rs` | 4,663 | Recursive-descent + Pratt parser supporting classic syntax, Fluid Prose, trait associated types, `any`/`dyn <Trait>`, `mut borrow`, contracts, `ghost`/`lemma`/`by`/`assert`, quantifiers, `nogc`, typed holes, and plain-English diagnostics |
| `src/type_check.rs` | 2,990 | HM let-polymorphism (generalization/instantiation), generics, trait associated types, dynamic `any <Trait>` objects, `borrow` auto-deref, typed holes (`E0050`), ghost/quantifier/contract typing, typo suggestions |
| `src/borrow_check.rs` | 1,186 | Ownership, statement-position NLL borrowing, exclusive `mut borrow` aliasing/immutability (`E0037`), iterator invalidation, Send/Sync analysis (`E0036`) |
| `src/ownership.rs` | 1,050 | Deterministic zero-GC linear/affine ownership (`E0058`), static leak-freedom (`E0059`), and deep recursive `MirInstr::Drop` planner (`--no-gc` / `Without GC.`) |
| `src/mir.rs` | 821 | Typed CFG MIR lowering with contracts, ghost/lemma metadata, Polonius-style CFG liveness, and explicit check obligations |
| `src/verifier.rs` | 4,939 | Path-sensitive static verifier: contracts, NIA (squares/monotonicity), `--check-overflow` (`E0057`), structural enum induction, mutable list framing, IEEE-754 float intervals, inductive loops, Tarjan SCC mutual-recursion termination (`E0055`), quantifiers, `--no-axioms` & ghost separation (`E0056`), proven check elision |
| `src/proof_kernel.rs` | 1,065 | Independently-auditable `ErnosTT` proof kernel: Fourier-Motzkin + Farkas multipliers, integer GCD cuts, NIA signs/squares/monotonicity, exact `i128` overflow bounds, float intervals, quantifier instantiation, lemma modus ponens (`--emit-proofs`, `--check-proofs`) |
| `src/smt.rs` | 396 | Zero-dependency SMT-LIB2 verification condition exporter (`--emit-smt`) and optional external `z3`/`cvc5` solver bridge (`--smt=auto\|z3\|cvc5\|off`) |
| `src/verify_cache.rs` | 376 | Pure-Rust FIPS 180-4 SHA-256 content-addressed verification cache with opaque callee contract/totality/ghost/FFI fingerprinting |
| `src/mir_opt.rs` | 725 | Proof-carrying MIR optimizer (ghost erasure, proven check elision, const folding, branch pruning, DCE) + independent translation validator (`--emit-mir-opt`) |
| `src/machine_model.rs` | 2,832 | Full-CFG ARM64 (AAPCS64) & x86-64 (System V) assembly operational semantics + translation validator (`--verify-native`: multi-path stack/ABI balance, bounds/overflow elision, structs/enums/floats) |
| `src/optimizer.rs` | 1,749 | Constant folding, DCE, CSE, LICM, contract-boundary-safe inlining, loop unrolling |
| `src/codegen.rs` | 5,725 | C codegen with ghost erasure, `--check-overflow` (`ep_checked_*` & elision), `EpCell` mutable closures, `EpVTable_*` trait objects, deep recursive zero-GC RAII destructors (`ep_nogc_drop_*`), and deterministic Unicode mangling (`ep_u_<utf8_hex>`) |
| `src/native_codegen.rs` | 1,331 | ARM64 native-assembly backend (macOS + Linux) with structs, enums, floats, lists, native proven bounds/overflow elision, and ghost erasure |
| `src/x86_64_codegen.rs` | 1,282 | x86-64 native-assembly backend (macOS + Linux) with structs, enums, floats, lists, native proven bounds/overflow elision, and ghost erasure |
| `src/llvm_codegen.rs` | 76 | LLVM IR backend (via `clang -emit-llvm`) |
| `src/lsp.rs` | 1,335 | Language Server Protocol with Unicode identifiers, contract/verification/trait keywords, hover, completions, diagnostics |
| `src/diagnostics.rs` | 528 | Rich localized error reporting (`E0036`–`E0059`) with ANSI colors and `--diag-format=json` |
| `src/package_fs.rs` | 495 | Path-traversal and symlink-hardened package filesystem layer |
| `src/bind_c.rs` | 1,441 | C-header binding generator (zero-dependency) |
| `src/main.rs` | 4,871 | CLI (`--verify`, `--check-overflow`, `--no-axioms`, `--check-proofs`, `--emit-proofs`, `--emit-mir-opt`, `--emit-smt`, `--verify-native`, `--no-gc`, `to-prose --lang`, `format`, `check`, `doc`, `test`), imports, REPL |
| `src/transpile_*.rs` (8 files) | 10,393 | Python, C, JS, Go, Rust, Ruby, Java, and TypeScript → ErnosPlain transpilers |
| `src/emit_prose.rs` | 3,047 | AST-driven Multilingual Fluid Prose emitter across all 10 languages (incl. contracts, ghost/lemma, quantifiers, `Without GC.`, `mut borrow`, `any <Trait>`, associated `type`) |
| `src/emit_{c,js,python}.rs` | 1,929 | Ernos → C, JavaScript, and Python emitters |
| `src/arm64.rs` | 264 | ARM64 machine-code encoder |
| `src/ast.rs` & `src/token.rs` | 366 | Shared AST and token/span definitions |
| **Total** | **61,544** | **Zero external crate dependencies** |

### Shared C runtime — one source of truth, embedded by both compilers

| File | Lines | Description |
|------|-------|-------------|
| `runtime/ep_runtime.c` | 6,447 | Generational GC (precise STW + write-barrier dedup) + deterministic zero-GC allocator (`ep_nogc_*` deep recursive RAII + `ep_nogc_assert_zero_leaks`), `EpCell` mutable closure cells, `EpTraitObj` vtables, dynamic >256 growable thread registry, `ep_contract_fail`, `ep_div_nonzero`/`ep_mod_nonzero`, UTF-8 text runtime, Fluid Prose helpers, coroutine/`EpFuture` scheduler, TCP/HTTP, SQLite, pure-C SHA-256/MD5/HMAC, FFI |
| `runtime/ep_builtins.c` | 275 | Builtin registration glue |

The reference compiler embeds this via `include_str!`; the self-hosted compiler embeds the **byte-for-byte same source** through the generated `ep_runtime_gen.ep` (regenerate with `tools/gen_runtime_ep.ep`). Both compilers therefore emit the identical GC, zero-GC allocator, contract runtime, accessors, and allocators — there is no "runtime drift" between them.

---

## Self-Hosting & the Bootstrap

This is the part most languages never finish. Ernos does — and proves it on every commit.

### The self-hosted compiler (`epc`) — written in Ernos, `23,240` source lines plus generated runtime

| File | Lines | Description |
|------|-------|-------------|
| `ep_i18n.ep` | 1,200 | Self-hosted multilingual normalizer (mirrors `src/i18n.rs`: header + script auto-detection, UTF-8 case folding, localized digits/punctuation, `..` range safety, f-string recursion) |
| `ep_i18n_tables.ep` | 2,899 | Generated from `i18n/languages.json` via `tools/gen_i18n.py` — identical 10-language rule tables (`1,426` rules) and emit profiles |
| `ep_lexer.ep` | 937 | Lexer — UTF-8 Unicode identifiers, `..` range tokens, indentation, blank-line paragraphs, possessives, sentence periods, f-string desugaring, keyword aliases |
| `ep_parser.ep` | 4,338 | Parser — full classic + Fluid Prose, generics, trait associated types, `any <Trait>`/`dyn <Trait>`, `mut borrow`, map literals, match guards/or-patterns, `private`, contracts, `ghost`/`lemma`/`by`/`assert`, quantifiers, `Without GC.`, typed holes |
| `ep_proof_kernel.ep` | 167 | Self-hosted `ErnosTT` certificate auditor (`--emit-proofs` / `--check-proofs`) — Farkas/LIA, NIA sign/square, overflow, float interval, and induction rules |
| `ep_mir.ep` | 267 | Self-hosted typed CFG MIR lowering & proof-carrying translation validator (`--emit-mir` / `--emit-mir-opt`) |
| `ep_smt.ep` | 162 | Self-hosted SMT-LIB2 exporter & optional external Z3/CVC5 bridge (`--emit-smt` / `--smt-solver`) |
| `ep_check.ep` | 3,566 | Semantic checker + static verifier (`E0037` exclusive `mut borrow`, `E0050`–`E0059`, NIA, `--check-overflow`, structural enum induction, mutable list framing, IEEE-754 float intervals, `--no-axioms`, Tarjan SCC mutual recursion, SHA-256 incremental cache, zero-GC ownership & static leak-freedom, JSON diagnostics) |
| `ep_optimizer.ep` | 144 | Integer literal constant folding (overflow-guarded, ghost-aware) |
| `ep_codegen.ep` | 6,289 | C code generator — ghost erasure, `--check-overflow` trapping & proven elision, `EpCell` mutable closures, `EpVTable_<Trait>` dynamic trait objects, deep recursive zero-GC `--no-gc` RAII destructors, Unicode C mangling, traits, `try`/Result, coroutine async |
| `ep_native.ep` | 938 | Self-hosted ARM64 & x86-64 native assembly backend (structs, enums, lists, bounds/overflow elision) + full-CFG `MachineModel` validator (`--native --verify-native`) |
| `ep_lsp.ep` | 189 | Self-hosted JSON-RPC 2.0 Language Server (`epc --lsp` / `epc lsp`: initialize, hover, completion, definition, live diagnostics) |
| `ep_emit_prose.ep` | 935 | Self-hosted 10-language Fluid Prose emitter (`epc to-prose --lang <code> --verify`) |
| `epc.ep` | 1,209 | Compiler driver — `--verify`, `--check-overflow`, `--no-axioms`, `--check-proofs`, `--emit-proofs`, `--emit-mir`, `--emit-mir-opt`, `--emit-smt`, `--native`, `--verify-native`, `--no-gc`, `--asan`, `--lsp`, `--diag-format=json`, `--lang`, `to-prose`, `test`, `check`, canonical `realpath` imports |
| `ep_runtime_gen.ep` | 6,954 | Generated: emits the shared C runtime verbatim (including `ep_nogc_*`, `EpCell`, `EpTraitObj`, dynamic thread registry & contract helpers) |

The self-hosted pipeline is a full `i18n → lex → parse → **check + verify + ProofKernel + MIR-TV** → **optimize** → C / ARM64 / x86-64 + MachineModel codegen`, not just a lex/parse/emit skeleton.

### What "done" actually means here

| Gate | Result | Verified by |
|------|--------|-------------|
| Rust unit & security regression tests | **114 / 114** (102 unit + 12 security) | `cargo test --release` |
| Full gap-closure & dual-compiler parity gate (NIA, `--check-overflow`, `--no-axioms`, Tarjan SCC `E0055`, SHA-256 cache, HM let-poly + assoc types + `any <Trait>` vtables + `EpCell` closures + `borrow` auto-deref, `E0037` mut borrow, `E0059` zero-GC static leak-freedom + deep recursive RAII ASan, 270 threads, native+`MachineModel`, `epc --lsp`, 10-lang — both compilers) | **21 / 21** | `bash tests/run_full_parity_gate.sh` |
| Rattle-parity verification gate (inductive binary search, Tarjan SCC mutual rec, quantifiers, ghost erasure, `ProofKernel`, MIR validator, SMT-LIB2, ARM64 `MachineModel`, zero-GC `--no-gc --asan`, 10-lang prose — both compilers) | **18 / 18** | `bash tests/run_rattle_parity_gate.sh` |
| Contracts, totality, MIR, typed holes, opaque cache & 10-lang gate (both compilers) | **21 / 21** | `bash tests/run_contracts_gate.sh` |
| Reference-compiler suite | **84 / 84** | `./run_tests.sh` |
| Multilingual 10-language parity gate (native Unicode, bakery ×10, cross-language imports, 10-hop chain, ASan) | **25 / 25** | `bash tests/run_multilingual_gate.sh` |
| Self-hosted parity (runnable programs `epc` compiles + runs correctly) | **55 / 55** | `bash tests/run_epc_parity.sh` |
| Compile-error gate (programs `epc`'s checker must reject) | **12 / 12**, 0 wrongly accepted | `bash tests/run_epc_parity.sh` |
| Fluid Prose English ASan/UBSan parity & diagnostics gate (both compilers) | **14 / 14** | `bash tests/run_prose_gate.sh` |
| Classic → Fluid Prose round-trip gate (bakery, all runnable tests, CLI modes, and all 15 self-hosted compiler modules) | **97 / 97** | `bash tests/run_to_prose_gate.sh` |
| v2 Hardening Gate (UTF-8, localized diagnostics, generics, maps, match guards/or-patterns, `private` modules, NLL, `ernos format`, 10-lang `epc to-prose`) | **28 / 28** | `bash tests/run_v2_features_gate.sh` |
| Differential suite (both compilers agree on 43 adversarial programs) | **43 / 43** | `bash tests/run_differential.sh` |
| ASan/UBSan adversarial audit probes (both compilers, memory + type + optimizer + runtime) | **25 / 25** | `bash tests/run_audit_probes.sh` |
| Stdlib coherence & link gate (24 modules audited, 23 link-tested on both compilers) | **PASS** | `bash tests/run_stdlib_gate.sh` |
| 3-stage self-compilation fixpoint (`stage1 == stage2 == stage3`, byte-identical) | **OK** | `bash tests/run_fixpoint.sh` |
| Rust-free, clang-only bootstrap (`boot0 → boot3`) → fixpoint → parity & full-parity gates | **OK** | `bash bootstrap/verify.sh` |
| Compiler build warnings (Rust `cargo build --release` + clang on `epc_compiled.c`) | **0** | `cargo build --release` & `./target/release/ernos epc.ep` |

Both compilers are verified under AddressSanitizer + UndefinedBehaviorSanitizer via `tests/run_audit_probes.sh` and `tests/run_full_parity_gate.sh` (covering GC tracing of structs, enums, closures, and multi-argument calls; deep recursive zero-GC RAII destructors; IEEE-754 float comparisons and `-0.0`; optimizer side-effect and global-variable safety; compile-time ownership, exclusive `mut borrow`, Send, and type rejections; JSON/map/crypto/static-server hardening; and `realpath` import canonicalization).

### Fully self-contained bootstrap — no Rust required

`bootstrap/epc_bootstrap.c` is `epc` compiled by `epc` (the fixpoint output). The whole toolchain rebuilds from a C compiler alone:

```bash
bash bootstrap/build.sh     # clang bootstrap/epc_bootstrap.c -> epc, then epc rebuilds epc.ep
bash bootstrap/verify.sh    # clang-only 3-stage fixpoint + parity suite + artifact-freshness check
```

`bootstrap/verify.sh` asserts the frozen C is **fresh** (matches the current `epc.ep`), so the artifact can never silently drift from source. Any change touching the self-hosted compiler must regenerate the bootstrap in the same commit.

The Rust compiler builds the same self-hosted compiler and remains the home of the optional cross-language Python/JS transpilers (while `epc` itself now ships a built-in JSON-RPC 2.0 LSP via `epc --lsp`, full verification/proof/MIR/SMT pipelines, and native ARM64/x86-64 backends):

```bash
./target/release/ernos epc.ep   # Rust compiler builds epc
./epc hello.ep && ./hello       # epc compiles programs — no Rust involved
```

---

## The Test Matrix

```bash
cargo test --release                   # Rust unit + security tests: 114/114 (102 + 12)
bash tests/run_full_parity_gate.sh     # 21/21 NIA, --check-overflow, --no-axioms, HM let-poly, any<Trait>, EpCell, E0037, E0059/deep RAII ASan, 270 threads, native+MachineModel, epc --lsp, 10-lang
bash tests/run_rattle_parity_gate.sh   # 18/18 ProofKernel, inductive binary search, SCCs, quantifiers, ghost erasure, MIR/ARM64 validators, --no-gc --asan, 10-lang
bash tests/run_contracts_gate.sh       # 21/21 contracts, totality, MIR, typed holes, opaque cache, 10-lang (ernos + epc)
./run_tests.sh                         # reference (Rust) compiler: 84/84
bash tests/run_multilingual_gate.sh    # 25/25 10-language parity, Unicode, cross-lang imports & 10-hop chain
bash tests/run_v2_features_gate.sh     # 28/28 UTF-8, generics, maps, guards/or-pats, private, NLL, format, epc to-prose
bash tests/run_epc_parity.sh           # self-hosted: 55/55 runnable + 12/12 rejections
bash tests/run_prose_gate.sh           # 14/14 Fluid Prose ASan/UBSan parity & diagnostics
bash tests/run_to_prose_gate.sh        # 97/97 Classic -> Fluid Prose round-trip & all 15 self-hosted compiler modules
bash tests/run_differential.sh         # both compilers agree on 43 adversarial programs
bash tests/run_audit_probes.sh         # 25/25 ASan/UBSan adversarial probes (ernos + epc)
bash tests/run_stdlib_gate.sh          # stdlib coherence + all 23 linkable modules (ernos + epc)
bash tests/run_key_input_gate.sh       # piped raw-keyboard + terminal size parity
bash tests/run_native_gate.sh          # native backend smoke + safety rejection
bash tests/run_check_gate.sh           # check-only ownership parity
bash tests/run_fixpoint.sh             # 3-stage byte-identical fixpoint
bash bootstrap/verify.sh               # clang-only, Rust-free end-to-end proof
```

Every one of the 67 primary programs in `tests/` (55 runnable + 12 compile-error) is exercised by **both** compilers. The reference suite also runs 6 conformance and 11 forensic programs for 84 total cases. `tests/differential/` holds 43 adversarial programs (operator precedence, GC stress, closure corner cases, type-safety probes) on which the two compilers' compiled binaries must produce byte-identical output. Conformance tests live in [`conformance/`](conformance/); the formal grammar and type/memory/concurrency rules are in [`spec/ernos-spec.md`](spec/ernos-spec.md).

---

## Syntax Quick Reference

| Concept | Syntax |
|---------|--------|
| Variable | `set x to 42` |
| String | `"hello"` or `f"value: {x}"` |
| Function | `define foo with a and b:` |
| Typed param | `with a as Int and b as Str` |
| Return type | `define foo returning Int:` |
| If/else | `if cond:` ... `else:` |
| While loop | `repeat while cond:` or `while cond:` |
| For-each | `for each item in list:` |
| Comparison | `equals`, `is not equal to`, `<`, `>`, `<=`, `>=`, `==`, `!=` |
| Logical | `&&`, `\|\|`, `not`, `and also`, `or else` |
| Struct | `define structure Name:` with `field x as Type` |
| Enum | `define choice Name:` with `variant X` |
| Match | `check expr:` with `if Pattern:` |
| Method | `define foo on StructName:` |
| Struct create | `create StructName:` (block with `field is value`) |
| Channel | `set ch to channel` |
| Send | `send value to ch` |
| Receive | `set v to receive from ch` |
| Spawn | `spawn function(args)` |
| Try | `try expression` |
| List literal | `[1, 2, 3]` or `["a", "b"]` |
| Map literal | `{"a": 1, "b": 2}` or `{}` |
| Import | `import "module"` or `import "module" as alias` |
| Closure | `set f to given x: return x * 2` |
| Contracts | `requires x > 0` / `It requires that x > 0.`, `ensures result >= old(x)` / `It guarantees that ...` |
| Loop proofs | `invariant i >= 0` / `Maintaining i >= 0.`, `decreases n - i` / `Decreasing n - i.` |
| Ghost & Lemmas | `Lemma to f ...:`, `Ghost let w be x.`, `By f(a and b).`, `Assert that cond.` |
| Quantifiers | `forall v in xs: v > 0` / `for every v in xs satisfies v > 0`, `exists i in 0..n: ...` |
| Totality & Zero-GC | `Total to f ...:` / `It always finishes.`, `Without GC.` / `nogc define f ...:` |
| Typed hole | `?`, `???`, `todo("hint")`, `to be decided` |
| Comment | `# this is a comment` |


---

## Language Specification

A formal specification is available in [`spec/ernos-spec.md`](spec/ernos-spec.md), including:
- Complete EBNF grammar
- Type system rules
- Memory model (ownership, borrowing, GC)
- Concurrency model (Send/Sync)
- Standard library contracts

Conformance tests are in the [`conformance/`](conformance/) directory.

---

## VS Code Syntax Highlighting

```bash
cp -R ernosplain-syntax ~/.vscode/extensions/
# Restart VS Code — all .ep files will have syntax highlighting
```

---

## License

Copyright 2026 Maria Smith / Ernos Labs. Licensed under the [Apache License 2.0](LICENSE) — free for anyone, for any purpose, with attribution (preserve [NOTICE](NOTICE)).

---

<p align="center">
  <b>Ernos</b> — Code that reads like English. Runs like C.
</p>
