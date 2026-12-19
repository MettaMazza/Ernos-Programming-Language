# Ernos Language Reference Manual

**Version 1.0.0**

Ernos is a statically-typed, compiled programming language with plain-prose syntax in 10 world languages, Hindley-Milner let-polymorphic type inference, formal static verification (`ErnosTT` proof kernel, MIR & ARM64/x86-64 machine-code validation), deterministic zero-GC ownership (`--no-gc`) alongside generational GC, and native code generation via C or direct ARM64/x86-64 assembly — implemented identically in both `ernos` (Rust) and self-hosted `epc`.

---

## Table of Contents

1. [File Structure & Indentation](#1-file-structure--indentation)
2. [Variables & Type Annotations](#2-variables--type-annotations)
3. [Operators](#3-operators)
4. [Control Flow](#4-control-flow)
5. [Functions](#5-functions)
6. [Structs & Methods](#6-structs--methods)
7. [Enums & Pattern Matching](#7-enums--pattern-matching)
8. [Concurrency](#8-concurrency)
9. [Ownership, Borrowing & Exclusive `mut borrow`](#9-ownership-borrowing--exclusive-mut-borrow)
10. [Closures, Mutable Captures (`EpCell`) & Higher-Order Functions](#10-closures-mutable-captures-epcell--higher-order-functions)
11. [Error Handling](#11-error-handling)
12. [Imports & Modules](#12-imports--modules)
13. [Standard Library](#13-standard-library)
14. [Compilation](#14-compilation)
15. [Iterator Protocol](#15-iterator-protocol)
16. [Doc Comments & API Documentation](#16-doc-comments--api-documentation)
17. [Fluid Prose English (Inform 7 Style)](#17-fluid-prose-english-inform-7-style)
18. [Formal Verification, Ghost Lemmas, Quantifiers & Zero-GC Ownership](#18-formal-verification-ghost-lemmas-quantifiers--zero-gc-ownership)

---

## 1. File Structure & Indentation

Ernos uses Python-style indentation for block structure.
- Blocks introduced with `:` (colon)
- Consistent spaces for nesting (4 spaces recommended)
- No curly braces `{}` or semicolons `;`
- Comments start with `#`

```ernos
# This is a comment
define main:
    if 10 > 5:
        display "Inside block"
    display "Outside block"
    return 0
```

---

## 2. Variables & Type Annotations

### Declaration
```ernos
set x to 42                        # inferred as Int
set name to "Alice"                # inferred as Str
set pi to 3.14159                  # inferred as Float
set flag to true                   # inferred as Bool
```

### Explicit Type Annotations
```ernos
set x as Int to 42
set name as Str to "Alice"
set ratio as Float to 3.14
```

Type annotations are optional — Hindley-Milner let-polymorphic inference determines types automatically, including generalizing unannotated helper functions and local closures across multiple call-site types.

---

## 3. Operators

### Arithmetic
| Shorthand | English | Operation |
|:---------:|:--------|:----------|
| `+` | `plus` | Addition |
| `-` | `minus` | Subtraction |
| `*` | `multiplied by` | Multiplication |
| `/` | `divided by` | Division |
| `%` | `modulo` | Remainder |

### Comparison
| Shorthand | English | Comparison |
|:---------:|:--------|:-----------|
| `<` | `is less than` | Less Than |
| `>` | `is greater than` | Greater Than |
| `<=` | — | Less Than or Equal |
| `>=` | — | Greater Than or Equal |
| `==` | `equals` / `is equal to` | Equal To |
| `!=` | `is not equal to` | Not Equal To |

### Logical
| Shorthand | English | Operation |
|:---------:|:--------|:----------|
| `&&` | `and also` | Logical AND |
| `\|\|` | `or else` | Logical OR |
| `not` | `not` | Logical NOT |

> **Note:** The `and` keyword is context-sensitive — inside conditions it acts as logical AND, inside function call parentheses it separates arguments.

```ernos
set result to 10 + 5 * 2           # 20 (precedence enforced)
if score > 90 && passed == true:
    display "Excellence!"
```

---

## 4. Control Flow

### If / Else / Else If
```ernos
if score >= 90:
    display "Grade A"
else if score >= 80:
    display "Grade B"
else:
    display "Grade C"
```

### Repeat While (loops)
```ernos
set i to 0
repeat while i < 10:
    display i
    set i to i + 1
```

The `while` shorthand also works:
```ernos
while i < 10:
    set i to i + 1
```

### For Each
```ernos
set items to create_list()
set ok to append_list(items and 10)
set ok to append_list(items and 20)

for each item in items:
    display item
```

### Break / Continue
```ernos
set i to 0
repeat while i < 100:
    set i to i + 1
    if i == 50:
        break
    if i % 2 == 0:
        continue
    display i
```

### Pattern Matching
```ernos
check status:
    if Success with value:
        display value
    if Error with msg:
        display msg
```

---

## 5. Functions

### Basic Functions
```ernos
define greet:
    display "Hello!"
    return 0

define add with a as Int and b as Int returning Int:
    return a + b
```

### Calling Functions
Arguments are separated by `and`:
```ernos
set result to add(10 and 20)
```

### Type Inference on Untyped Functions
```ernos
define double with x:
    return x * 2       # infers x must be Int (from * operator)

define main:
    display double(21)        # ✓ works: 42
    display double("hello")   # ✗ REJECTED: expected Int, found Str
    return 0
```

### Async Functions
```ernos
async define fetch_data with url as Str returning Int:
    set data to ep_net_connect(url and 80)
    return data

define main:
    set result to await fetch_data("example.com")
    display result
    return 0
```

---

## 6. Structs & Methods

### Defining Structs
```ernos
define structure Point:
    field x as Int
    field y as Int

define structure User:
    field name as Str
    field age as Int
```

### Creating Instances
```ernos
set p to create Point:
    x is 10
    y is 20

set user to create User:
    name is "Alice"
    age is 30
```

### Methods
```ernos
define distance on Point with other as Point returning Int:
    set dx to self.x - other.x
    set dy to self.y - other.y
    return dx * dx + dy * dy

define main:
    set a to create Point:
        x is 0
        y is 0
    set b to create Point:
        x is 3
        y is 4
    display a.distance(b)    # 25
    return 0
```

---

## 7. Enums & Pattern Matching

```ernos
define choice Result:
    variant Ok with value as Int
    variant Error with message as Str

define main:
    set r to Ok with 42
    check r:
        if Ok with value:
            display value
        if Error with msg:
            display msg
    return 0
```

---

## 8. Concurrency

### Spawn Threads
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
    display a + b
    return 0
```

### Channels
```ernos
define producer with ch:
    send 42 to ch
    return 0

define main:
    set ch to create_channel()
    spawn producer(ch)
    set value to receive from ch
    display value    # 42
    return 0
```

> **Note:** Channel creation uses either `channel` (keyword) or `create_channel()` (function call). Send syntax is `send value to channel`. Receive syntax is `receive from channel`.

### Structured Concurrency (Task Groups)
Ernos supports structured concurrency using Task Groups, timeouts, cancellations, and cooperative async sleeping:

```ernos
import "stdlib/structured" as s

async define worker with id as Int and val as Int returning Int:
    set dummy to await sleep_ms(50)
    display f"Worker {id} done"
    return val

define main:
    set group to s_create_group()
    s_add_task(group and worker(1 and 100))
    s_add_task(group and worker(2 and 200))
    
    # Wait for all tasks to complete
    set results to s_wait_group(group)
    display get_list(results and 0)  # 100
    display get_list(results and 1)  # 200
    return 0
```

- `s_create_group()`: Returns a new task group handler.
- `s_add_task(group and fut)`: Spawns/adds an async future task to the group.
- `s_wait_group(group)`: Waits until all tasks in the group complete. If any task returns a negative error code (e.g. `-1`), all other running tasks in the group are cancelled, and a list of results is returned.
- `s_timeout(ms and fut)`: Returns the future's result if it finishes within `ms`, otherwise cancels the future and returns `-1`.
- `s_cancel(fut)`: Aborts execution of the task corresponding to `fut`.
- `sleep_ms(ms)`: Sleep for `ms` milliseconds. Inside the event loop (an `async` task) it is a non-blocking cooperative sleep that yields back to the scheduler. Outside the event loop (ordinary synchronous code) it blocks the calling thread for the full duration and returns an already-completed future, so `set ok to sleep_ms(800)` really waits 800 ms.

---

## 9. Ownership, Borrowing & Exclusive `mut borrow`

Ernos enforces memory safety at compile time across both `ernos` and `epc` using Non-Lexical Lifetimes (NLL), shared immutable `borrow` (with auto-deref and implicit auto-borrow), exclusive `mut borrow` (`E0037`), and optional deterministic zero-GC ownership (`--no-gc` / `Without GC.`, `E0058`/`E0059`):

```ernos
# ✓ Valid: exclusive mutable borrow
define push_one with mut borrow xs as List:
    append_list(xs and 99)
    return 0

# ✗ REJECTED (E0037): cannot mutate through shared immutable borrow
define bad_push with borrow xs as List:
    append_list(xs and 1)      # Compilation error E0037!
    return 0

# ✗ REJECTED (E0036): cannot send borrowed reference to thread
define consume with data:
    display data
    return 0

define main:
    set x to create_list()
    spawn consume(borrow x)    # Compilation error E0036!
    return 0
```

Rules:
- Each value has exactly one owner.
- Shared `borrow` permits multiple simultaneous readers and auto-derefs cleanly, but forbids mutation (`E0037`).
- Exclusive `mut borrow` permits in-place mutation while forbidding simultaneous aliases (`mut borrow` + `mut borrow` or `borrow` + `mut borrow` of the same owner, `E0037`).
- Borrows expire at their last use statement position (NLL).
- Borrowed references cannot be sent to spawned threads or channels (`E0036`).
- Under `--no-gc` / `Without GC.`, linear/affine moves (`E0058`) and static leak-freedom (`E0059`) are enforced statically with deep recursive RAII destructors and exit-time `ep_nogc_assert_zero_leaks()`.

---

## 10. Closures, Mutable Captures (`EpCell`) & Higher-Order Functions

```ernos
define apply with f and x as Int returning Int:
    return f(x)

define main:
    set doubler to given x:
        return x * 2
    display apply(doubler and 21)    # 42

    # Mutable outer-variable capture (automatically boxed into EpCell)
    set count to 0
    set inc to given step:
        set count to count + step
        return count
    display inc(3)                   # 3
    display inc(4)                   # 7
    return 0
```

---

## 11. Error Handling

```ernos
set result to try risky_operation()
if result == 0:
    display "Operation failed safely"
else:
    display "Success"
```

---

## 12. Imports & Modules

### Basic Import
```ernos
import "string"
import "fs"
import "json"
```

Standard library modules are resolved by name — `import "string"` resolves to `stdlib/string.ep`. Relative paths also work: `import "mylib.ep"`.

### Namespace Import
```ernos
import "math" as m

define main:
    set result to m_absolute(-42)
    display result    # 42
    return 0
```

When using `import "module" as alias`, all functions from the module are available with the `alias_` prefix while also remaining available by their original names.

---

## 13. Standard Library

24 modules available: `string`, `collections`, `fs`, `net`, `http`, `json`, `csv`, `datetime`, `crypto`, `regex`, `sync`, `os`, `test`, `log`, `math`, `sort`, `sql`, `gui`, `hash`, `toml`, `static_server`, `websocket`, `select`, `structured`.

### Core Modules

| Module | Description |
|--------|-------------|
| `string` | String manipulation, builder, formatting |
| `collections` | HashMap, HashSet, Stack, Queue, PriorityQueue |
| `fs` | File I/O, directory operations, paths |
| `os` | Environment, process, system info |
| `datetime` | Timestamps, formatting, arithmetic |
| `math` | Arithmetic and mathematical functions |
| `json` | JSON parsing and generation |
| `csv` | CSV parsing and generation |
| `regex` | Pattern matching |
| `crypto` | Hashing, encoding, random |
| `sync` | Mutex, RWLock, Atomic, Barrier, Semaphore |
| `net` / `http` | TCP sockets, HTTP client and server |
| `test` | Assertions and test runner |
| `log` | Structured logging |
| `sort` | Sorting algorithms |
| `sql` | SQLite bindings |
| `gui` | GUI via raylib |
| `hash` | Hashing utilities |
| `toml` | TOML config parsing |
| `static_server` | Static file HTTP server |
| `websocket` | WebSocket protocol |
| `select` | I/O multiplexing |
| `structured` | Structured concurrency (task groups, timeouts) |

---

## 13.1. Bridge Libraries (FFI)

Pre-built bindings for popular C libraries using dynamic loading. Located in `stdlib/bridge/`:

```ernos
import "stdlib/bridge/sqlite"

define main:
    set db to sqlite_open("test.db")
    set _ to sqlite_exec(db and "CREATE TABLE users (name TEXT, age INT)")
    set _ to sqlite_close(db)
    return 0
```

Available bridges (29): `sqlite`, `curl`, `zlib`, `openssl`, `pcre`, `jansson`, `raylib`, `sdl2`, `ncurses`, `cairo`, `libpng`, `stb_image`, `stb_truetype`, `miniaudio`, `libsndfile`, `libsodium`, `expat`, `libgit2`, `libuv`, `lmdb`, `termbox2`, `portmidi`, `freetype`, `lua`, `mongoose`, `mosquitto`, `libnotify`, `libusb`, `chipmunk`.

### Dynamic Library Loading (Low-Level FFI)

```ernos
define main:
    set lib to ep_dlopen("libm.dylib")
    set abs_fn to ep_dlsym(lib and "abs")
    set result to ep_dlcall1(abs_fn and -42)
    display result    # 42
    set _ to ep_dlclose(lib)
    return 0
```

FFI Functions:
- `ep_dlopen(path)` — load shared library, returns handle
- `ep_dlsym(handle and name)` — find symbol, returns function pointer
- `ep_dlclose(handle)` — close library
- `ep_dlcall0(fn)` through `ep_dlcall10(fn and a1 ... and a10)` — call with 0-10 integer args
- `ep_dlcall_f0(fn)` through `ep_dlcall_f6(fn and f1 ... and f6)` — call with 0-6 float args

---

## 13.2. C Header Binding Generator

Generate ErnosPlain bindings from C headers:

```bash
ernos bind /usr/include/math.h -o math_bindings.ep
ernos bind mylib.h -o mylib.ep
```

Parses: function declarations, struct definitions, enums, typedefs, `#define` constants.

---

## 13.3. Cross-Language Transpilers

Translate source code from other languages into ErnosPlain:

```bash
ernos transpile script.py -o script.ep     # Python → ErnosPlain
ernos transpile program.c -o program.ep    # C → ErnosPlain
ernos transpile app.js -o app.ep           # JavaScript → ErnosPlain
```

Supported extensions: `.py`, `.c`, `.h`, `.js`, `.mjs`, `.go`, `.rs`, `.rb`, `.java`, `.ts`



## 14. Compilation

### Basic Usage
```bash
./target/release/ernos program.ep    # Compile with -O2
./program                            # Run the native binary
```

### Build Modes (Full Parity in Both `ernos` and Self-Hosted `epc`)
```bash
ernos program.ep --release                      # Compile with -O3 + LTO
ernos program.ep --debug                        # Compile with -O0 + debug symbols
ernos --check [--diag-format=json] program.ep   # Full static validation & typed holes (E0050)
ernos --verify --check-proofs --check-overflow --no-axioms program.ep  # Strict proof audit + overflow (E0057) + zero-axiom (E0056)
ernos --verify --emit-mir-opt program.ep        # Proof-carrying MIR optimizer & translation validation
ernos --verify --emit-smt [--smt=auto] file.ep  # SMT-LIB2 export + optional z3/cvc5 solver bridge
ernos --native --verify --verify-native --check-overflow file.ep  # ARM64/x86-64 native codegen + full-CFG MachineModel
ernos --no-gc --verify [--asan] program.ep      # Deterministic zero-GC ownership (0 GC roots, E0037/E0058/E0059, deep RAII)
ernos lsp / epc --lsp                           # JSON-RPC 2.0 Language Server Protocol
ernos format program.ep                         # Auto-format Classic or 10-language Fluid Prose
ernos to-prose program.ep --lang es --verify    # Lossless 10-language prose translation (also `epc to-prose`)
ernos --repl                                    # Interactive REPL
ernos program.ep --asan                         # AddressSanitizer (also `epc --asan`)
```

The `--native` backend (in both `ernos` and self-hosted `epc`) emits ARM64/x86-64 assembly for functions, arithmetic, comparisons, loops, structs/fields/methods, enums/`check`, lists (with proven bounds-check elision), `--check-overflow` traps/elisions, maps, and IEEE-754 floats, then links the shared C runtime using the system assembler/linker and Clang or GCC. Async coroutines, closures, threads/channels, and HTTP/TLS compile via the portable C backend.

### Cross-Platform
The generated C code compiles on any platform with a C compiler:
```bash
# macOS
clang program_compiled.c -O2 -o program -lpthread

# Linux
gcc program_compiled.c -O2 -o program -lpthread
```

---

## Type System Summary

| Type | Description | Example |
|------|-------------|---------|
| `Int` | 64-bit signed integer | `42` |
| `Float` | 64-bit IEEE-754 double | `3.14` |
| `Bool` | Boolean | `true`, `false` |
| `Str` | String literal (immutable) | `"hello"` |
| `DynStr` | Heap-allocated string | `concat("a" and "b")` |
| `Any` | Top type (untyped container returns) | `get_list(l and 0)` |
| `List of T` / `List<T>` | Dynamic array | `[1, 2, 3]`, `create_list()` |
| `Map<K, V>` | Hash map | `{"a": 1}`, `create_map()` |
| `StructName` | Named struct (generic `<T>` supported) | `create Point: ...` |
| `EnumName` | Tagged union (generic `<T>` supported) | `Ok with 42` |
| `any <Trait>` / `dyn <Trait>` | Dynamic trait object (fat pointer `EpTraitObj`) | `with item as any Printable` |
| Trait `type <Assoc>` | Trait associated type (`type Item` / `type Item is Int`) | `define trait Container:` |

---

## 15. Iterator Protocol

ErnosPlain supports custom iterators and iteration protocols using the `Iterator` trait and `IterResult` choice type defined in `collections`.

### Defining an Iterator

Any structure implementing the `Iterator` trait can be iterated over in a `for each` loop:

```ernos
import "collections"

define structure RangeIterator:
    field current as Int
    field limit as Int

implement Iterator for RangeIterator:
    define next returning IterResult:
        if self.current < self.limit:
            set val to self.current
            set self.current to self.current + 1
            return Next with val
        else:
            return Done

define main:
    set iter to create RangeIterator:
        current is 0
        limit is 5
    
    for each num in iter:
        display num    # Prints 0, 1, 2, 3, 4
    
    return 0
```

---

## 16. Doc Comments & API Documentation

ErnosPlain supports generating API documentation from triple-hash (`###`) doc comments:

### Writing Doc Comments

Place `###` doc comments immediately before the declaration of functions, structures, choices (enums), or traits:

```ernos
### Calculates the square of a given integer.
define square with n as Int returning Int:
    return n * n
```

### Generating Documentation

Use the `doc` CLI subcommand to automatically scan files and compile markdown API summaries:

```bash
ernos doc my_program.ep -o api_docs.md
```

---

## 17. Fluid Prose English (Inform 7 Style)

Ernos supports a **fully backwards-compatible Fluid Prose English** surface syntax alongside its classic indented-colon syntax, implemented identically in both `ernos` (Rust) and `epc` (self-hosted). Programs can be written in natural English sentences and paragraphs — with **no colons, no indentation, and no boilerplate `define main:` required**.

### Implicit Top-Level Scripts

Executable English prose at the top level automatically synthesizes `main` (returning `0` if no explicit return is present). Explicit `define main:` and `To start.` remain supported.

```ernos
Say "Hello from Fluid Prose Ernos!".
Let total be 10.
Add 5 to total.
Say "Total is " joined with total.
```

### Sentence & Block Structure

Three equivalent clause/block forms work uniformly across `To`, `If`, `Unless`, `While`, `Until`, `Repeat`, `For`, and `Check`:

| Form | Example | Ends With |
|------|---------|-----------|
| **Inline comma clause** | `If stock is zero, say "Empty."; set ok to no.` | Period `.` (clauses chained with `;`, `, then`, or `and then`) |
| **Flat prose block** | `If stock is below 5.` … `Otherwise.` … `Done.` | `Done.`, `End.`, `End if.`, or `That is all.` |
| **Paragraph `To` rule** | `To greet with name as Text.` … *(blank line)* | Blank line or `Done.` / `End.` |
| **Classic indented block** | `if stock < 5:` *(indented)* | Dedent |

### Declarations & English Type Names

English type aliases normalize automatically to Ernos core types (`Number`/`Whole`/`Integer` → `Int`, `Decimal`/`Real` → `Float`, `Text`/`String` → `Str`, `Flag`/`Boolean`/`Truth` → `Bool`, `List [of T]` → `List<T>`, `Map`/`Table`/`Dictionary` → `Map`, `any <Trait>`/`dyn <Trait>` → trait object):

```ernos
A Pastry has a name as Text, a price as Number, and a stock as Number.
A Payment can be Cash, or Card with last_four as Text.

To sell on a Pastry with qty as Number returning Number.
If self's stock is below qty, give back 0.
Decrease self's stock by qty.
Give back qty * the price of self.
Done.

To double with n as Number returning Number, give back n * 2.
```

### Natural Verbs, Possessives, Predicates & Collections

- **Assignment & mutation**: `Let x be 5.`, `Remember x is 5.`, `Change x to 8.`, `Put 8 into x.`, `Add 3 to x.`, `Increase x by 3.`, `Subtract 2 from x.`, `Decrease x by 2.`, `Multiply x by 4.`, `Divide x by 2.`
- **Output & I/O**: `Say expr.`, `Show expr.`, `Print expr.`, `Write text to the file "out.txt".`, `read the file "out.txt"`, `the contents of the file "out.txt"`, `read a line`, `read a number`.
- **Field access, methods & creation**: `a new Pastry with name "Croissant", price 350, and stock 6`, `croissant's stock`, `the price of croissant`, `w's inner's code`. Inside methods (`To <m> on <Type>`), `my <field>` is a natural shorthand for `self's <field>` (`Decrease my stock by qty.`, `my hero's hp`) and `me` aliases `self` (`Ask me to restock with 3.`). Blank lines are allowed inside any `To ... .` rule closed with `Done.` / `End.`.
- **Lists & strings**: `a list of "a", "b", and "c"`, `an empty list`, `an empty map`, `Append x to list.`, `Put x into the list xs.`, `Change item idx of xs to val.`, `Increase the first item of xs by 5.`, `Remove the item 1 from xs.`, `the length of xs` (`count`/`size`/`number of items in`), `the first item of xs`, `the last item of xs`, `the item 1 of xs`, `a joined with b`, `text contains "sub"`, `the uppercase of s`, `the lowercase of s`, `the trimmed s`.
- **Control flow & predicates**: `Unless cond, ...`, `Until cond. ... Done.`, `Repeat 5 times, ...`, `For each n from 1 to 10, ...`, `Check x. When Cash, ... When Card with d, ... Otherwise, ... Done.`, `When x is Cash, ...`, `is [not] empty|even|odd|positive|negative|zero|above|over|below|under`, `and` / `or` inside conditions (including `If ask me to check with x is 1 and ...`), `yes` / `no` booleans, `Stop.` (`break`), `Skip.` (`continue`), `Give back expr.` (`return`).
- **Calls & imports**: `Call fn with a and b.`, `Run fn with a, b.`, `Ask obj to method with a.`, `Use "math".`, `Include "string" as s.`

All new prose words are matched contextually so existing variables named `a`, `the`, `add`, `count`, `done`, `end`, `say`, `item`, or `times` continue to work without conflict. See [`examples/bakery_prose.ep`](examples/bakery_prose.ep) and [`examples/starlight_citadel.ep`](examples/starlight_citadel.ep) for complete end-to-end programs.

### Converting Existing Classic `.ep` Projects (`ernos to-prose`)

`ernos to-prose` uses the Ernos AST (not fragile regexes) to convert single `.ep` files or entire project directories into Fluid Prose English while preserving file headers, section `#` comments, `###` doc comments, float f-strings, generics, and traits:

```bash
# Preview a single file on stdout
ernos to-prose examples/bakery.ep

# Convert a single file with full parse + AST + type/borrow/safety verification
ernos to-prose examples/bakery.ep -o bakery_prose.ep --verify

# Safely dry-run and verify an entire repository (writes nothing)
ernos to-prose ./my_project --dry-run --verify

# Convert an entire repository in place (atomic: aborts with 0 files modified if any file fails)
ernos to-prose ./my_project --in-place --verify

# Or mirror into a new output directory without touching the originals
ernos to-prose ./my_project -o ./my_project_prose --verify

# Also available via `ernos emit`
ernos emit examples/bakery.ep --prose -o bakery_prose.ep
```

---

## 18. Formal Verification, Ghost Lemmas, Quantifiers & Zero-GC Ownership

ErnosPlain integrates formal verification directly into both Classic syntax and 10-language Fluid Prose (see [`THREAT_MODEL.md`](THREAT_MODEL.md) and [`skills/ernos-contracts/SKILL.md`](skills/ernos-contracts/SKILL.md)).

### Contracts, Inductive Loops, Quantifiers & Ghost Lemmas

| Construct | Classic Syntax | Fluid Prose English |
|---|---|---|
| Precondition | `requires b > 0` | `It requires that b > 0.` |
| Postcondition | `ensures result >= old(x)` | `It guarantees that the result >= the old x.` |
| Loop invariant | `invariant i >= 0` | `Maintaining i >= 0.` |
| Termination measure | `decreases hi - lo` | `Decreasing hi - lo.` |
| Inline assertion | `assert cond` / `prove cond` | `Assert that cond.` / `Prove that cond.` |
| Ghost / Lemma | `ghost define ...` / `lemma define f ...:` | `Ghost to ...` / `Lemma to f ...:` |
| Ghost binding / Apply | `ghost set w to x`, `by f(a and b)` | `Ghost let w be x.`, `By f(a and b).` |
| Quantifiers | `forall v in xs: v > 0`, `exists i in 0..n: ...` | `for every v in xs satisfies v > 0`, `there exists ... satisfies ...` |
| Totality | `total define f ...:` | `Total to f ...:` / `It always finishes.` |
| Zero-GC Ownership | `nogc define f ...:` | `Without GC.` (or CLI `--no-gc`) |
| Trusted FFI Axiom | `trusted external define c_fn ...:` | `trusted external define c_fn ...:` |
| Typed Hole | `?`, `???`, `todo("hint")` | `to be decided` |

```ernos
Lemma to positive_add with a as Int and b as Int:
    It requires that a > 0.
    It requires that b > 0.
    It guarantees that a + b > 0.

Total to first_ratio with xs as List of Int returning Int:
    Without GC.
    It requires that length_list(xs) >= 1.
    It requires that for every v in xs satisfies v > 0.
    It guarantees that the result >= 0.
    Set h to get_list(xs and 0).      # bounds check statically elided
    Ghost let w be h.                 # erased from MIR, C, and assembly
    By positive_add(h and 1).         # erased; discharges proof
    Assert that h + 1 > 0.            # proven & elided
    Return 100 / h.                   # proven non-zero -> ep_div_nonzero
```

### Verification Guarantees & Error Codes (`E0037`, `E0050`–`E0059`)
- **`E0037`**: Exclusive `mut borrow` aliasing violation or attempt to mutate through an immutable `borrow` reference (enforced by NLL borrow checker in both `ernos` and `epc`).
- **`E0050`**: Unresolved typed hole (reports inferred `expected_type`, in-scope `locals`, and active `contracts` in `--diag-format=json`).
- **`E0051` / `E0052` / `E0053`**: Statically violated `requires`, `ensures`/`assert`, or inductive loop `invariant` (hard compile-time errors even without `--verify`).
- **`E0054`**: Unproven obligation in strict `--verify` mode (without `--verify`, unproven checks fall back to runtime `ep_contract_fail`).
- **`E0055`**: Missing or non-decreasing `decreases` measure on a loop or direct/mutually recursive Tarjan SCC cycle in a `total` function.
- **`E0056`**: Totality, ghost-separation, or `--no-axioms` violation (hole, unproven `/`/`%` divisor, calling non-total fn, untrusted FFI, impure builtin, calling a `ghost`/`lemma` function from runtime code, or body-less lemma / `trusted external` axiom under `--no-axioms`).
- **`E0057`**: Signed 64-bit integer overflow (`--check-overflow`) statically refuted or unproven under `--verify --check-overflow` (falls back to `ep_checked_add`/`sub`/`mul` in C or `adds`/`subs`/`smulh`+`brk #3` / `jno`+`ud2` in native assembly when unproven).
- **`E0058`**: Zero-GC linear/affine ownership violation (use-after-move, double-move, returning local borrow, or async/spawn/channel under `--no-gc` / `Without GC.`).
- **`E0059`**: Zero-GC static leak-freedom violation (discarded fresh heap allocation or temporary heap allocation passed directly to a non-consuming builtin under `--no-gc` / `Without GC.`).

### Proof Kernel, MIR Validation, Overflow Auditing & Full-CFG Machine-Code Validation (Both `ernos` & `epc`)
- **`--check-proofs` / `--emit-proofs`**: Independently audits every emitted `ProofCertificate` through the small `ErnosTT` kernel (`src/proof_kernel.rs` and `ep_proof_kernel.ep` — LIA Fourier-Motzkin + Farkas + GCD cuts, NIA squares/signs/monotonicity, exact `i128` overflow bounds, structural enum induction, mutable list framing, finite IEEE-754 float intervals).
- **`--check-overflow` / `--no-axioms`**: Enforces signed 64-bit overflow safety (`E0057` + proven check elision) and zero-axiom proof auditing (`E0056`).
- **`--emit-mir-opt`**: Runs proof-carrying MIR optimizations (ghost erasure, proven check elision, const folding, DCE) and validates every transformation in both `ernos` and `epc`.
- **`--emit-smt` / `--smt=auto|z3|cvc5|off`**: Exports SMT-LIB2 verification conditions and optionally bridges to external solvers in both `ernos` and `epc`.
- **`--native --verify --verify-native`**: Formally validates emitted ARM64 (AAPCS64) and x86-64 (System V) assembly (including structs, enums, floats, native bounds/overflow elision, and full-CFG multi-path stack balance) via `MachineModel` in both `ernos` and `epc`.
- **`--lsp` / `lsp`**: Starts the zero-dependency JSON-RPC 2.0 Language Server in either `ernos lsp` or self-hosted `epc --lsp`.

---

<p align="center"><b>Ernos</b> — Code that reads like English. Runs like C.</p>
