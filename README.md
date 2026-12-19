<p align="center">
  <h1 align="center">Ernos Programming Language</h1>
  <p align="center">A compiled language with plain-English syntax, unification-based type inference, garbage-collected memory with ownership-safety checks, C-level performance — and a compiler that compiles itself all the way down to a Rust-free, clang-only bootstrap.</p>
</p>

<p align="center">
  <a href="#"><img src="https://img.shields.io/badge/Version-1.0.0-blue.svg" alt="Version"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-Apache_2.0-blue.svg" alt="License: Apache-2.0"></a>
  <a href="#the-test-matrix"><img src="https://img.shields.io/badge/Rust_suite-84%2F84-brightgreen.svg" alt="Rust suite 84/84"></a>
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

- **Generics & Polymorphic Type Checking**: `A Box<T> has value as T.`, `An Option<T> can be Some with value as T or None.`, `To identity<T> with x as T returning T:` (supports both `<T, E>` and `of T and E`, with full HM instantiation and rigid type-parameter checking).
- **Map Literals & Typed Maps**: `Let prices be {"bread": 700, "pastry": 425}.`, `{}`, `Map<Text, Number>`, with compile-time key/value homogeneity checks.
- **Match Guards, Or-Patterns & Shared Exhaustiveness**: `When Sale with amt if amt > 500`, `When Sale with amt where amt > 100`, `When Ping or Pong`, `When 1 or 2 or 3`, `When "yes" or "y"`, with guard fallthrough and non-exhaustive warnings in both compilers.
- **Module `private` Visibility Encapsulation**: `private To helper`, `private A Secret` (and localized `Privado`, `私有`, `निजी`, `Privé`, `خاص`, `Privat`, `非公開`, `Приватный`) — collision-free per-module mangling plus compile-time rejection of external access.
- **UTF-8 Text Runtime & Localized Diagnostics**: `utf8_length`, `byte_length`, `utf8_substring`, `utf8_char_at`, `utf8_codepoint_at`, `utf8_from_codepoint`, UTF-8 case-folding & trimming, localized 10-language error carets, 10-language VS Code TextMate grammar, and Unicode LSP.
- **Non-Lexical Lifetimes (NLL) Borrow Checker**: Borrows expire after their last read in **both** `ernos` and self-hosted `epc`.

See [`docs/MULTILINGUAL.md`](docs/MULTILINGUAL.md) and [`examples/multilingual/`](examples/multilingual/) for all 9 non-English native demos and the complete language guide.

### The headline: Ernos compiles itself, with no Rust in the loop

Ernos ships **two** complete compilers for the same language:

- **`ernos`** — the reference compiler, written in Rust (~34k lines).
- **`epc`** — the self-hosted compiler, **written entirely in Ernos** (`ep_i18n.ep`, `ep_i18n_tables.ep`, `ep_lexer.ep`, `ep_parser.ep`, `ep_check.ep`, `ep_optimizer.ep`, `ep_codegen.ep`, `ep_emit_prose.ep`, `ep_runtime_gen.ep`, `epc.ep`).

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
- **Type inference with unification** — types are inferred even without annotations (HM-style unification; no let-generalization yet)
- **Enforced type checking** — declared return types, list-element types, and undefined names are hard errors that stop compilation
- **Ownership & borrowing analysis** — use-after-move, move-while-borrowed, modify-while-borrowed, and returning a borrow of a local are rejected (enforced in codegen, backed by the GC)
- **Send/Sync safety** — borrowed references cannot be sent to spawned threads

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
| **Checker** | `ernos check file.ep` | Full static validation without code generation |
| **Test Runner** | `ernos test file.ep` | Run tests |
| **Builtins** | `ernos --list-builtins` | Show all built-in functions |
| **Debug** | `ernos file.ep --debug` | Compile with `-O0 -g` |
| **Release** | `ernos file.ep --release` | Compile with `-O3 -flto` |
| **ASAN** | `ernos file.ep --asan` | Compile with AddressSanitizer |
| **WASM** | `ernos file.ep --wasm` | Compile to WebAssembly |
| **Native** | `ernos file.ep --native` | Native assembly frontend + shared C runtime |
| **LSP** | `ernos --lsp` | Language Server Protocol for editor support |
| **Doc Gen** | `ernos doc file.ep -o api.md` | Generate API documentation from doc comments |
| **Bind** | `ernos bind header.h` | Generate .ep bindings from C headers |
| **Transpile** | `ernos transpile file.py` | Translate Python/C/JS/Go/Rust/Ruby/Java/TS to EP |

`--native` supports a deliberately smaller AST subset than the default C
backend and reports unsupported constructs explicitly. It emits the program
frontend as architecture-specific assembly, but compiles and links the shared
C runtime, so a system assembler/linker and Clang or GCC are still required.

### 🌍 Platform Support
- **macOS** (ARM64 + x86_64) — primary development platform
- **Linux** (x86_64 + aarch64, GCC or Clang) — supported

> **Note:** Windows has partial C runtime polyfills (`#ifdef _WIN32` blocks) but is not tested or officially supported yet.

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
Source (.ep)
    ↓
  Lexer → Tokens
    ↓
  Parser → AST
    ↓
  Type Checker (unification-based inference) — hard errors
    ↓
  Borrow Checker (ownership analysis) — hard errors
    ↓
  Optimizer (constant folding, dead code elimination)
    ↓
  Codegen → C source (includes ownership safety checks)
    ↓
  Clang -O2 → Native binary
```

> **Note:** The codegen phase performs additional ownership checks (use-after-move, borrow violations) as a safety net alongside the dedicated borrow checker. Both must pass for compilation to succeed.

### Reference compiler (Rust) — `~40,900` lines across 30 modules

| File | Lines | Description |
|------|-------|-------------|
| `src/i18n.rs` | 1,133 | Multilingual pre-lexer normalizer (header + zero-header script detection, localized digits/punctuation, context-aware disambiguation, f-string recursion, O(1) English fast path) |
| `src/i18n_tables.rs` | 2,649 | Generated from `i18n/languages.json` via `tools/gen_i18n.py` — 10 languages, 1,205 rules, full emit vocabularies |
| `src/lexer.rs` | 1,071 | Tokenizer with Unicode identifiers, indentation, blank-line paragraphs, possessives, sentence periods, contextual aliases |
| `src/parser.rs` | 3,826 | Recursive-descent + Pratt parser supporting classic indented syntax, Fluid Prose (`my`/`me`, list writes, multi-paragraph `To`), caseless Unicode enum variants, and plain-English diagnostics |
| `src/type_check.rs` | 2,164 | Type inference via unification with closest-name typo suggestions and plain-English hints |
| `src/borrow_check.rs` | 862 | Ownership, NLL borrowing, iterator invalidation, Send/Sync analysis |
| `src/optimizer.rs` | 1,663 | Constant folding, DCE, CSE, LICM, inlining, loop unrolling |
| `src/codegen.rs` | 4,318 | C code generation with deterministic Unicode C symbol mangling (`ep_u_<utf8_hex>`) (runtime lives in `runtime/`, embedded via `include_str!`) |
| `src/llvm_codegen.rs` | 76 | LLVM IR backend (via `clang -emit-llvm`) |
| `src/lsp.rs` | 1,198 | Language Server Protocol implementation |
| `src/diagnostics.rs` | 382 | Rich error reporting with ANSI colors |
| `src/native_codegen.rs` | 661 | ARM64 native-assembly backend (macOS + Linux) |
| `src/x86_64_codegen.rs` | 631 | x86-64 native-assembly backend (macOS + Linux) |
| `src/bind_c.rs` | 1,441 | C-header binding generator (zero-dependency) |
| `src/main.rs` | 3,216 | CLI (`to-prose --lang` with deep AST verifier, `--list-languages`, `--lang`, `emit`, `check`, `doc`, `test`), imports, REPL, compilation pipeline |
| `src/transpile_py.rs` | 2,673 | Python → Ernos transpiler |
| `src/transpile_c.rs` | 1,376 | C → Ernos transpiler |
| `src/transpile_js.rs` | 1,235 | JavaScript → Ernos transpiler |
| `src/transpile_go.rs` | 1,362 | Go → Ernos transpiler |
| `src/transpile_rs.rs` | 1,211 | Rust → Ernos transpiler |
| `src/transpile_rb.rs` | 1,080 | Ruby → Ernos transpiler |
| `src/transpile_java.rs` | 731 | Java → Ernos transpiler |
| `src/transpile_ts.rs` | 725 | TypeScript → Ernos transpiler |
| `src/emit_prose.rs` | 2,821 | AST-driven Multilingual Fluid Prose emitter across all 10 languages (preserves `#` / `###` comments and Unicode identifiers) |
| `src/emit_c.rs` | 575 | Ernos → C emitter |
| `src/emit_js.rs` | 637 | Ernos → JavaScript emitter (enums → ES classes, trait-impl dispatch, Fluid Prose helpers) |
| `src/emit_python.rs` | 646 | Ernos → Python emitter |
| `src/arm64.rs` | 264 | ARM64 machine-code encoder |
| `src/ast.rs` | 199 | Shared abstract syntax tree definitions |
| `src/token.rs` | 109 | Token and source-span definitions |
| **Total** | **40,935** | |

### Shared C runtime — one source of truth, embedded by both compilers

| File | Lines | Description |
|------|-------|-------------|
| `runtime/ep_runtime.c` | 5,145 | Generational GC (precise STW + conservative stack scan, adaptive nursery threshold, O(1) write-barrier dedup, `EP_OBJ_ENUM`/`EP_OBJ_CLOSURE` tracing, OOM-guarded allocators), pointer-safe object accessors, fluid prose helpers (`ep_len`, `ep_list_last`, `ep_join_text`), coroutine/`EpFuture` scheduler, TCP/HTTP, SQLite, pure-C SHA-256/MD5/HMAC, FFI |
| `runtime/ep_builtins.c` | 235 | Builtin registration glue |

The reference compiler embeds this via `include_str!`; the self-hosted compiler embeds the **byte-for-byte same source** through the generated `ep_runtime_gen.ep` (regenerate with `tools/gen_runtime_ep.ep`). Both compilers therefore emit the identical GC, accessors, and allocators — there is no "runtime drift" between them.

---

## Self-Hosting & the Bootstrap

This is the part most languages never finish. Ernos does — and proves it on every commit.

### The self-hosted compiler (`epc`) — written in Ernos, ~12,440 source lines plus generated runtime

| File | Lines | Description |
|------|-------|-------------|
| `ep_i18n.ep` | 1,116 | Self-hosted multilingual normalizer (mirrors `src/i18n.rs`: header + script auto-detection, UTF-8 case folding, localized digits/punctuation, f-string recursion) |
| `ep_i18n_tables.ep` | 1,304 | Generated from `i18n/languages.json` via `tools/gen_i18n.py` — identical 10-language rule tables |
| `ep_lexer.ep` | 921 | Lexer — UTF-8 Unicode identifiers, indentation, blank-line paragraphs, possessives, sentence periods, f-string desugaring, scientific floats, keyword aliases |
| `ep_parser.ep` | 3,403 | Parser — full classic + Fluid Prose (`my`/`me`, list writes, multi-paragraph `To`), Unicode enum variants, implicit `main`, plain-English diagnostics, traits, enums, closures |
| `ep_check.ep` | 713 | Semantic checker — O(1) HashMap lookup tables, reserved-name shadowing, Send-safety (borrows & borrow vars), iterator invalidation, list homogeneity, top-level constants, variable/return/argument/enum-variant type checking |
| `ep_optimizer.ep` | 132 | Integer literal constant folding (overflow-guarded) |
| `ep_codegen.ep` | 4,430 | C code generator — deterministic Unicode C mangling (`ep_u_<utf8_hex>`), closures, IEEE-754 floats, traits, iterator protocol, `try`/Result, coroutine async, GC-rooted temporaries, globals |
| `epc.ep` | 420 | Compiler driver — `--lang`, `--list-languages`, per-module auto-detection, module flattening, canonical `realpath` import deduplication, aliased imports, `-O2` builds, `test`/`check` subcommands |
| `ep_runtime_gen.ep` | 5,572 | Generated: emits the shared C runtime verbatim |

The self-hosted pipeline is a full `i18n → lex → parse → **check** → **optimize** → codegen`, not just a lex/parse/emit skeleton.

### What "done" actually means here

| Gate | Result | Verified by |
|------|--------|-------------|
| Rust unit tests | **67 / 67** | `cargo test --release` |
| Reference-compiler suite | **84 / 84** | `./run_tests.sh` |
| Multilingual 10-language parity gate (native Unicode, bakery ×10, cross-language imports, 10-hop chain, ASan) | **25 / 25** | `bash tests/run_multilingual_gate.sh` |
| Self-hosted parity (runnable programs `epc` compiles + runs correctly) | **55 / 55** | `bash tests/run_epc_parity.sh` |
| Compile-error gate (programs `epc`'s checker must reject) | **12 / 12**, 0 wrongly accepted | `bash tests/run_epc_parity.sh` |
| Fluid Prose English ASan/UBSan parity & diagnostics gate (both compilers) | **14 / 14** | `bash tests/run_prose_gate.sh` |
| Classic → Fluid Prose round-trip gate (bakery, all runnable tests, CLI modes, and 10-module self-hosted compiler) | **97 / 97** | `bash tests/run_to_prose_gate.sh` |
| v2 Hardening Gate (UTF-8, localized diagnostics, generics, maps, match guards/or-patterns, `private` modules, NLL, `ernos format`, 10-lang `epc to-prose`) | **28 / 28** | `bash tests/run_v2_features_gate.sh` |
| Differential suite (both compilers agree on 43 adversarial programs) | **43 / 43** | `bash tests/run_differential.sh` |
| ASan/UBSan adversarial audit probes (both compilers, memory + type + optimizer + runtime) | **25 / 25** | `bash tests/run_audit_probes.sh` |
| 3-stage self-compilation fixpoint (`gen2 == gen3`, byte-identical) | **OK** | `bash tests/run_fixpoint.sh` |
| Rust-free, clang-only bootstrap → recompile → fixpoint → full suite | **OK** | `bash bootstrap/verify.sh` |
| Cargo build warnings | **0** | `cargo build --release` |

Both compilers are verified under AddressSanitizer + UndefinedBehaviorSanitizer via `tests/run_audit_probes.sh` (covering GC tracing of structs, enums, closures, and multi-argument calls; IEEE-754 float comparisons and `-0.0`; optimizer side-effect and global-variable safety; compile-time ownership, borrow, Send, and type rejections; JSON/map/crypto/static-server hardening; and `realpath` import canonicalization).

### Fully self-contained bootstrap — no Rust required

`bootstrap/epc_bootstrap.c` is `epc` compiled by `epc` (the fixpoint output). The whole toolchain rebuilds from a C compiler alone:

```bash
bash bootstrap/build.sh     # clang bootstrap/epc_bootstrap.c -> epc, then epc rebuilds epc.ep
bash bootstrap/verify.sh    # clang-only 3-stage fixpoint + parity suite + artifact-freshness check
```

`bootstrap/verify.sh` asserts the frozen C is **fresh** (matches the current `epc.ep`), so the artifact can never silently drift from source. Any change touching the self-hosted compiler must regenerate the bootstrap in the same commit.

The Rust compiler builds the same self-hosted compiler and remains the home of the two features intentionally kept Rust-only — the **LSP** and the **cross-language transpilers**:

```bash
./target/release/ernos epc.ep   # Rust compiler builds epc
./epc hello.ep && ./hello       # epc compiles programs — no Rust involved
```

---

## The Test Matrix

```bash
cargo test --release               # Rust unit tests:                67/67
./run_tests.sh                     # reference (Rust) compiler:      84/84
bash tests/run_multilingual_gate.sh # 25/25 10-language parity, Unicode, cross-lang imports & 10-hop chain
bash tests/run_v2_features_gate.sh # 28/28 UTF-8, generics, maps, guards/or-pats, private, NLL, format, epc to-prose
bash tests/run_epc_parity.sh       # self-hosted: 55/55 runnable + 12/12 rejections
bash tests/run_prose_gate.sh       # 14/14 Fluid Prose ASan/UBSan parity & diagnostics
bash tests/run_to_prose_gate.sh    # 97/97 Classic -> Fluid Prose round-trip & self-hosted proof
bash tests/run_differential.sh     # both compilers agree on 43 adversarial programs
bash tests/run_audit_probes.sh     # 25/25 ASan/UBSan adversarial probes (ernos + epc)
bash tests/run_stdlib_gate.sh      # stdlib coherence + all linkable modules
bash tests/run_key_input_gate.sh   # piped raw-keyboard + terminal size parity
bash tests/run_native_gate.sh      # native backend smoke + safety rejection
bash tests/run_check_gate.sh       # check-only ownership parity
bash tests/run_fixpoint.sh         # 3-stage byte-identical fixpoint
bash bootstrap/verify.sh           # clang-only, Rust-free end-to-end proof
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
| Import | `import "module"` or `import "module" as alias` |
| Closure | `set f to given x: return x * 2` |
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
