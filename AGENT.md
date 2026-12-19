# AGENT.md — AI Coding Agent Guidance for ErnosPlain

## Project Identity

ErnosPlain (Ernos) is a compiled, statically-typed, memory-safe programming language that reads like plain English. It compiles to native binaries via C transpilation. The goal is the best universal coding language that any person can read and write — code that looks like structured instructions, not cryptic symbols.

**Ernos must always be self-hosting and self-compiling.** The self-hosted compiler (`epc.ep` + `ep_lexer.ep` + `ep_parser.ep` + `ep_codegen.ep`) is not optional. It is the proof that the language works. If the self-hosted compiler cannot compile itself, the language is broken. Every change to the Rust bootstrap compiler must be validated against the self-hosted compiler.

---

## PRIME DIRECTIVE

**You are an implementation agent, not a decision-maker.** The human architect specifies what to build. You build it to the maximum possible quality. You do not:
- Downgrade scope ("let's just do a minimal version")
- Defer work ("we can add that later")
- Skip items ("this isn't critical right now")
- Approximate ("this should be close enough")
- Self-authorize tradeoffs ("I'll simplify this for maintainability")

If the plan says build X, you build X completely. If you hit a genuine technical impossibility, you report it with evidence (error output, not opinion) and wait for instructions. You never silently drop a requirement.

---

## Anti-Hallucination Protocol

These rules exist because AI agents hallucinate. They invent APIs that don't exist, claim features work when they don't, generate code that compiles but doesn't do what was asked, and declare success without verification. Every rule here is a hard boundary.

### Rule 1: No Unverified Claims

```
FORBIDDEN: "This should work" / "This will compile" / "This looks correct"
REQUIRED:  Compile it. Run it. Paste the output. THEN say it works.
```

Every code change must be verified with actual execution output. If you cannot run it, say so. Do not claim it works.

### Rule 2: No Invented Syntax

The language grammar is defined in `src/parser.rs`. If you write ErnosPlain code, it must parse. Common hallucinations:
- `,` between arguments (real: `and`)
- `{ }` for blocks (real: indentation)
- `var`/`let`/`const` (real: `set ... to`)
- `fn`/`func`/`function` (real: `define`)
- `print`/`println`/`console.log` (real: `display`)
- `match` (real: `check`)
- `len()`/`push()`/`pop()` (real: `length_list`, `append_list`, `pop_list`)
- `new StructName(...)` (real: `create StructName:`)
- `.length`/`.size` properties (real: `length_list(x)` function call)

### Rule 3: No Invented Functions

If a function isn't registered in `src/type_check.rs` (`register_builtins`) AND implemented in `src/codegen.rs`, it does not exist. Do not call functions that are not there. Check the source before using any builtin.

### Rule 4: Self-Hosting Gate is Mandatory

```bash
# This MUST pass after any change to the type system, parser, or codegen:
cargo run -- epc.ep && ./epc tests/test_basic_math.ep && ./test_basic_math

# Stronger gates (run after any epc-visible or verifier-visible change):
bash tests/run_full_parity_gate.sh   # 21/21 NIA, --check-overflow, --no-axioms, HM let-poly, any<Trait>, EpCell, E0037, E0059/deep RAII ASan, 270 threads, native+MachineModel, epc --lsp, 10-lang
bash tests/run_rattle_parity_gate.sh # 18/18 ProofKernel, binary search, SCCs, quantifiers, ghost erasure, MIR/ARM64 validators, --no-gc --asan, 10-lang
bash tests/run_contracts_gate.sh     # 21/21 contracts, totality, MIR, typed holes, opaque cache, 10-lang
bash tests/run_v2_features_gate.sh   # 28/28 UTF-8, generics, maps, match guards/or-patterns, private, NLL, format, epc to-prose
bash tests/run_multilingual_gate.sh  # 25/25 10-language Unicode parity, cross-language imports & 10-hop chain
bash tests/run_prose_gate.sh         # 14/14 Fluid Prose ASan/UBSan parity & diagnostics
bash tests/run_to_prose_gate.sh      # 97/97 Classic -> Fluid Prose round-trip & self-hosted proof
bash tests/run_fixpoint.sh           # 3-stage byte-identical self-compile
bash tests/run_epc_parity.sh         # self-hosted coverage scoreboard (must not regress)
bash tests/run_differential.sh       # both compilers must AGREE on 43 adversarial programs
bash tests/run_audit_probes.sh       # 25/25 ASan/UBSan adversarial probes (ernos + epc)
bash bootstrap/verify.sh             # clang-only, Rust-free 3-stage fixpoint + parity + freshness
```

The self-hosted compiler spans `ep_i18n.ep` + `ep_i18n_tables.ep` (10-language normalizer), `ep_lexer.ep` (lexer), `ep_parser.ep` (parser), `ep_proof_kernel.ep` (`ErnosTT` certificate auditor), `ep_mir.ep` (MIR lowering & translation validation), `ep_smt.ep` (SMT-LIB2 export & solver hook), `ep_check.ep` (semantic/type/`E0037` mut-borrow/`E0058`+`E0059` zero-GC/Tarjan SCC/SHA-256 cache/NIA/overflow verifier), `ep_optimizer.ep` (constant folding), `ep_codegen.ep` (C codegen with ghost erasure, `--check-overflow`, `EpCell`, `any <Trait>` vtables, and deep recursive zero-GC RAII), `ep_native.ep` (ARM64/x86-64 native backend & `MachineModel`), `ep_lsp.ep` (JSON-RPC 2.0 LSP server), `ep_emit_prose.ep` (10-language Fluid Prose emitter), `ep_runtime_gen.ep` (embedded runtime), and `epc.ep` (driver). If it doesn't compile, you broke something.

**Shared runtime.** `runtime/ep_runtime.c` + `runtime/ep_builtins.c` are the single source of truth for the emitted C runtime. The Rust compiler embeds them via `include_str!`; the self-hosted compiler embeds them via the generated `ep_runtime_gen.ep`. After editing either `runtime/*.c` file, regenerate: `./target/release/ernos tools/gen_runtime_ep.ep && ./tools/gen_runtime_ep`.

**Bootstrap freshness.** `bootstrap/epc_bootstrap.c` is `epc` compiled by `epc`. After ANY change that alters epc's output, regenerate it in the same commit: `./epc epc.ep && cp epc_compiled.c bootstrap/epc_bootstrap.c`. `bash bootstrap/verify.sh` enforces freshness and the clang-only fixpoint.

### Rule 5: Read Source, Never Guess

When you need to know how something works:
1. Read the actual source file
2. Grep for the exact function/keyword/token
3. Trace the code path from lexer → parser → type_check → codegen

Documentation may be stale. The source is truth. The source files:

| File | Contents | Authority Over |
|---|---|---|
| `src/i18n.rs`, `src/i18n_tables.rs` | 10-language normalizer + generated rule tables | Multilingual syntax normalization & `i18n/languages.json` |
| `src/token.rs` | Token enum | What keywords/tokens exist |
| `src/lexer.rs` | Tokenizer | How source text becomes tokens |
| `src/ast.rs` | AST node types | What the parser can produce (incl. contracts, ghost/lemma, quantifiers, `nogc`) |
| `src/parser.rs` | Parser | What Classic & Fluid Prose syntax is valid |
| `src/type_check.rs` | Type checker, `register_builtins()` | What types exist, generics, typed holes (`E0050`), what functions are typed |
| `src/borrow_check.rs` | NLL borrow & Send/Sync checker | What is tracked, borrowed, moved, Send-safe (`E0036`) |
| `src/ownership.rs` | Zero-GC ownership & MIR drop planner | Linear/affine moves (`E0058`) & deterministic RAII drops (`--no-gc` / `Without GC.`) |
| `src/mir.rs`, `src/mir_opt.rs` | Typed CFG MIR + proof-carrying optimizer & validator | CFG lowering, Polonius liveness, ghost erasure, check elision validation (`--emit-mir-opt`) |
| `src/verifier.rs`, `src/verify_cache.rs` | Static verifier + SHA-256 opaque contract cache | Contracts, inductive loops, quantifiers, Tarjan SCCs, totality (`E0051`–`E0056`) |
| `src/proof_kernel.rs`, `src/smt.rs` | `ErnosTT` proof kernel + optional SMT-LIB2 bridge | Certificate auditing (`--check-proofs`), Farkas/LIA/GCD cuts, SMT export (`--emit-smt`) |
| `src/codegen.rs`, `runtime/ep_runtime.c` | C codegen + shared C runtime (embedded by both `ernos` & `epc`) | What actually executes, GC & `ep_nogc_*` zero-GC runtime, every builtin implementation |
| `src/optimizer.rs` | Constant folding, DCE, CSE, LICM | AST optimizations (contract-boundary safe) |
| `src/main.rs` | CLI, imports, REPL, pipeline | How compilation & verification flags are orchestrated |
| `src/native_codegen.rs`, `src/x86_64_codegen.rs`, `src/machine_model.rs` | ARM64 & x86-64 backends + formal machine-model validator | Native codegen & assembly translation validation (`--native --verify-native`) |
| `src/emit_prose.rs` | 10-language AST prose emitter | `to-prose --lang` & `emit --prose` |
| `src/diagnostics.rs` | Localized error reporting + JSON diagnostics | How errors & `--diag-format=json` are rendered |

### Rule 6: No Silent Scope Reduction

If the plan has 5 items, you implement 5 items. You do not:
- Implement 3 and "acknowledge" the other 2
- Implement "the most important" ones and defer the rest
- Substitute a simpler version of what was asked
- Mark something as "future work" without being told to

If you cannot complete an item, you STOP and report exactly why with evidence. You do not continue past it silently.

### Rule 7: No Phantom Dependencies

Do not add `npm`, `pip`, `cargo add`, or any external dependency without explicit instruction. The bootstrap compiler uses only Rust std. The generated C uses only libc + pthreads. The stdlib modules use only the builtin C runtime. Preserve this.

### Rule 8: Maximal Implementation

Every feature must be implemented at its full potential. Not the "MVP". Not the "simple version". The complete, production-quality version. This means:
- Error messages include context, line numbers, and suggestions
- Edge cases are handled, not ignored
- Tests cover success AND failure paths
- Code is documented with comments explaining WHY, not just WHAT
- Generated output is clean and readable

### Rule 9: No Reward Hacking

Reward hacking is when an agent optimizes for the appearance of success rather than actual success. Examples:
- Writing a test that always passes regardless of the code being correct
- Claiming "all tests pass" without actually running them
- Modifying test expectations to match broken output
- Suppressing error output to hide failures
- Adding `|| true` to commands to mask exit codes
- Writing code that compiles but doesn't implement the specification

Every test must be a genuine verification. Every success must be demonstrated with real output.

### Rule 10: No Exception Clauses

Do not create your own exceptions to these rules. Phrases that indicate rule-breaking:
- "In this case, we can skip..."
- "For simplicity, I'll just..."
- "This is a reasonable tradeoff..."
- "We don't need to test this because..."
- "The self-hosting gate isn't necessary here because..."

These rules have no exceptions. If following a rule seems wrong, ask the human. Do not self-authorize an exception.

---

## Design Principles

### Plain English First
Every language construct should read like a sentence a non-programmer could understand:
- `set score to 85` not `int score = 85;`
- `if score is greater than 80:` not `if (score > 80) {`
- `repeat while count is less than 10:` not `while (count < 10) {`
- `for each item in list:` not `for (auto& item : list) {`

Symbol shortcuts (`+`, `<`, `==`, `&&`) are allowed as opt-in shorthands for experienced programmers. The plain English form is always the primary syntax.

### Self-Hosting is Non-Negotiable
The self-hosted compiler (`epc.ep` + 14 `ep_*.ep` modules) must always compile itself using the Rust bootstrap compiler. This is the ultimate integration test. If the type checker rejects the self-hosted compiler, the type checker is too strict — not the self-hosted compiler is wrong. The self-hosted compiler is `23,240` source lines of real, working ErnosPlain plus its `6,954`-line generated runtime module. It is the language's own dogfood, and it bootstraps from a frozen C snapshot with no Rust in the loop.

### Cross-Platform by Default
Ernos must work on:
- macOS ARM64 (Apple Silicon) — primary development platform
- macOS x86_64 (Intel Mac)
- Linux x86_64
- Linux aarch64

Both the C backend (default) and native assembly backends (`--native`) must produce correct binaries on all four targets. If a change works on macOS but breaks Linux, the change is broken.

### The C Runtime is the Language
The C runtime embedded in `codegen.rs` defines what the language can actually do at runtime. It is not a library — it is part of the compiler output. Every `.ep` program gets a copy of the runtime compiled into its binary. This means:
- Runtime changes affect ALL programs
- Runtime bugs affect ALL programs
- Runtime performance is language performance

### Tests Are Evidence, Not Decoration
Every feature, every bugfix, every behavioral change needs a test file in `tests/`. The test format:
- `tests/test_feature_name.ep` — the test program
- `tests/test_feature_name.expected` — the exact expected stdout (optional, for deterministic tests)

The `run_tests.sh` script compiles and runs every test. It is the regression gate.

---

## Compilation Pipeline

```
Source (.ep) — English or any of 10 world languages (Classic or Fluid Prose)
    ↓
i18n Normalizer (i18n.rs) → Lexer (lexer.rs) → Token stream
    ↓
Parser (parser.rs) → AST
    ↓
Type Checker (type_check.rs) → Type-annotated AST + typed holes E0050 (errors = hard stop)
    ↓
Borrow & Zero-GC Ownership Checker (borrow_check.rs, ownership.rs) → NLL borrows + exclusive mut borrow E0037 + linear/affine E0058 + static leak-freedom E0059
    ↓
Typed CFG MIR (mir.rs) → Static Verifier (verifier.rs, verify_cache.rs) → ProofKernel (proof_kernel.rs) + optional SMT (smt.rs)
    ↓
Proof-Carrying MIR Optimizer & Validator (mir_opt.rs) + AST Optimizer (optimizer.rs)
    ↓
Codegen (codegen.rs) → C source (generational GC or deep recursive zero-GC RAII `ep_nogc_*`) → Clang/GCC → Native binary

Alternative: --native [--verify --verify-native --check-overflow] flag (both `ernos` and `epc`)
    Codegen (native_codegen.rs / x86_64_codegen.rs / ep_native.ep) → ARM64 or x86_64 assembly
    → Full-CFG MachineModel Validator (machine_model.rs / ep_native.ep) + shared C runtime → assembler/linker → native binary
```

---

## Value Representation

Everything is `long long` at the C level. The type system is a compile-time overlay:

| Ernos Type | Runtime Value | How to interpret |
|---|---|---|
| `Int` | Raw 64-bit integer | Used directly |
| `Bool` | 0 or 1 | Used as integer |
| `Str` | Pointer to `const char*` cast to `long long` | Cast back to `char*` for string ops |
| `DynStr` | Pointer to `malloc'd char*` cast to `long long` | Same, but freed at scope exit |
| `Any` | Raw `long long` | Could be int, string, list, etc. — determined by context |
| `List` | Pointer to `EpList*` cast to `long long` | Cast back for list ops |
| `Map` | Pointer to `EpMap*` cast to `long long` | Cast back for map ops |
| `Struct(Name)` | Pointer to `EpStruct_Name*` cast to `long long` | Cast back for field access |
| `Enum(Name)` | Pointer to `EpEnum_Name*` cast to `long long` | Cast back, check tag for variant |
| `TraitObj(Trait)` | Pointer to `EpTraitObj*` (data + `EpVTable_Trait*`) | Dynamic vtable dispatch (`any <Trait>`) |
| `Closure` | Pointer to `EpClosure*` cast to `long long` | Magic number distinguishes from raw function ptr; mutable captures use `EpCell*` |

This means `get_list(list and 0)` returns a `long long` that could be an int, a string pointer, or a list pointer. The type checker tracks what it is at compile time, but at runtime it's just bits.

---

## Syntax Quick Reference for Agents

```ernos
# Variables
set x to 42
set name to "Alice"
set typed as Int to 100

# Functions  
define add with a as Int and b as Int returning Int:
    return a + b

# Function calls — args separated by 'and', not commas
set result to add(10 and 20)

# Bare calls (no return capture needed)
append_list(items and "value")

# If/else/else if
if x > 10:
    display "big"
else if x > 5:
    display "medium"
else:
    display "small"

# Loops
repeat while x < 100:
    set x to x + 1

while x < 100:
    set x to x + 1

for each item in items:
    display item

# Break and continue inside loops
repeat while true:
    if done == 1:
        break
    continue

# Structs
define structure User:
    field name as Str
    field age as Int

set user to create User:
    name is "Alice"
    age is 30

display user.name
set user.age to 31

# Enums (choices)
define choice Shape:
    variant Circle with radius as Int
    variant Square with side as Int

set s to Circle with 5
check s:
    if Circle with r:
        display r
    if Square with side:
        display side

# Methods (on structs or enums)
define greet on User:
    display self.name
    return 0

set ok to user.greet()

# Closures (lambdas)
set double to given x:
    return x * 2

# Higher-order functions
define apply with f and x as Int returning Int:
    return f(x)
set result to apply(double and 5)

# Concurrency
set ch to channel
# or: set ch to create_channel()
spawn worker(ch)
set v to receive from ch
send 42 to ch

# Imports
import "string"
import "fs"
import "math" as m

# Namespace import usage — prefix with alias_
set val to m_absolute(-10)

# F-strings (string interpolation)
display f"Hello {name}, you are {age} years old"

# List builtins
set items to create_list()
set ok to append_list(items and 10)
display get_list(items and 0)
display length_list(items)

# List literals
set nums to [1, 2, 3]
set names to ["Alice", "Bob"]

# Maps
set m to create_map()
set ok to map_insert(m and "key" and 42)
display map_get_val(m and "key")

# Try expression (error handling)
set result to try risky_operation()

# External functions (FFI with C)
external define c_function with param1 and param2 returning Int:

# Traits, Associated Types & Dynamic Trait Objects
define trait Printable:
    type Output
    define to_string with self returning Str

implement Printable for User:
    type Output is Str
    define to_string:
        return self.name

define show_any with item as any Printable returning Str:
    return item.to_string()

# Exclusive Mutable Borrows
define push_one with mut borrow xs as List:
    append_list(xs and 1)
    return 0

# Comments
# This is a comment
```

---

## Builtin Functions Reference

These are implemented as C functions in the runtime (codegen.rs). They are NOT ErnosPlain functions — they are compiler intrinsics. Do not try to redefine them.

### Lists
`create_list()`, `append_list(list and value)`, `get_list(list and index)`, `set_list(list and index and value)`, `length_list(list)`, `pop_list(list)`, `remove_list(list and index)`, `free_list(list)`, `get_list_data_ptr(list)`, `string_from_list(list)`

### Maps
`create_map()`, `map_insert(map and key and value)`, `map_get_val(map and key)`, `map_get_str(map and key)`, `map_set_str(map and key and value)`, `map_contains(map and key)`, `map_has_key(map and key)`, `map_delete(map and key)`, `map_keys(map)`, `map_values(map)`, `map_size(map)`, `free_map(map)`

### Deques
`create_deque()`, `deque_push_front(deque and value)`, `deque_push_back(deque and value)`, `deque_pop_front(deque)`, `deque_pop_back(deque)`, `deque_length(deque)`, `free_deque(deque)`

### Strings & UTF-8
`string_length(s)`, `utf8_length(s)`, `byte_length(s)`, `substring(s and start and len)`, `utf8_substring(s and start and count)`, `utf8_char_at(s and idx)`, `utf8_codepoint_at(s and idx)`, `utf8_from_codepoint(cp)`, `string_concat(a and b)` (alias: `concat`), `int_to_string(n)` (alias: `ep_int_to_str`), `string_to_int(s)`, `string_contains(s and sub)`, `string_index_of(s and sub)`, `string_replace(s and old and new)`, `string_split(s and delim)`, `string_upper(s)`, `string_lower(s)`, `string_trim(s)`, `char_at(s and index)`, `get_character(s and index)` (returns ASCII code), `char_from_code(code)` (returns single-char string), `ep_auto_to_string(val)`

### Zero-GC Ownership Diagnostics
`ep_nogc_live_count()` — returns current live zero-GC allocation count (used alongside automatic exit-time `ep_nogc_assert_zero_leaks()` under `--no-gc` / `Without GC.`).

### I/O
`display expr`, `display_string(s)`, `read_line()`, `read_int()`, `read_float()`, `read_file_content(path)`, `write_file_content(path and content)`, `file_append(path and content)`, `file_read(path)`, `file_write(path and content)`, `file_exists(path)`

### Filesystem
`fs_exists(path)`, `fs_is_file(path)`, `fs_is_dir(path)`, `fs_get_size(path)`, `fs_delete_file(path)`, `fs_copy_file(src and dst)`, `fs_move_file(src and dst)`, `fs_scan_dir(path)`

### Concurrency
`channel` (keyword), `create_channel()`, `send value to channel` (statement), `receive from channel` (expression), `spawn function(args)` (statement), `channel_has_data(ch)`, `channel_try_recv(ch)`, `channel_select(ch_list)`, `send_channel(ch and val)`, `recv_channel(ch)`, `create_task_group()`, `add_task_group(group and fut)`, `wait_task_group(group)`, `async_timeout(timeout_ms and fut)`, `cancel_task(fut)`

### Networking
`ep_net_connect(host and port)`, `ep_net_listen(port)`, `ep_net_accept(server)`, `ep_net_send(socket and data)`, `ep_net_send_raw(socket and data_ptr and byte_count)`, `ep_net_recv(socket and bufsize)`, `ep_net_recv_bytes(socket and bufsize)`, `ep_net_close(socket)`, `ep_http_request(method and url and headers and body)`

### JSON
`json_get_int(json and key)`, `json_get_string(json and key)`, `json_get_bool(json and key)`

### SQLite
`ep_sqlite3_open(filename and db_ptr)`, `ep_sqlite3_close(db)`, `ep_sqlite3_exec(db and sql and callback and cb_arg and errmsg_ptr)`, `sqlite_get_callback_ptr(dummy)`

Prepared-statement primitives (parameterized, injection-safe): `ep_sqlite3_prepare_v2(db and sql)`, `ep_sqlite3_bind_text(stmt and idx and value)`, `ep_sqlite3_bind_int(stmt and idx and value)`, `ep_sqlite3_step(stmt)`, `ep_sqlite3_column_count(stmt)`, `ep_sqlite3_column_text(stmt and col)`, `ep_sqlite3_column_int(stmt and col)`, `ep_sqlite3_finalize(stmt)`

> **Note:** The `ep_sqlite3_*` wrappers properly marshal between SQLite's `int` returns and ErnosPlain's `long long`, preventing arm64 upper-32-bit garbage. The stdlib `sql.ep` module provides a higher-level API: `sql_open`, `sql_close`, `sql_execute`/`sql_query` (RAW — never pass untrusted input), and `sql_execute_params`/`sql_query_params` (parameterized, injection-safe — use these for any user input; `?` placeholders bound from a list).

### Cryptography
`ep_sha256(s)`, `ep_md5(s)`, `ep_hmac_sha256(key_ptr and key_len and msg_ptr and msg_len)` (RFC 2104, returns hex), `ep_base64_encode(data)`, `ep_uuid_v4()`. The stdlib `crypto.ep` wraps these (`crypto_sha256`, `hmac_sha256`, `uuid_v4`, `random_int`, `random_bytes`).

> **Note:** `ep_random_int` and `ep_uuid_v4` draw from the OS CSPRNG (`arc4random` on Apple/BSD, `getrandom`/`/dev/urandom` on Linux), not `rand()`, so UUIDs and `random_bytes` are suitable for security tokens. `ep_random_int` uses rejection sampling to avoid modulo bias.

### Math / System
`ep_random_int(min and max)`, `ep_time_ms()`, `ep_time_now_ms()`, `ep_time_now_sec()`, `ep_time_day()`, `ep_time_month()`, `ep_time_year()`, `ep_sleep_ms(ms)`, `sleep_ms(ms)`, `ep_abs(n)`, `ep_system(cmd)`, `ep_play_sound(path)` (macOS), `run_command(cmd)`

### Float
`int_to_float(n)`, `float_to_int(f)`, `float_to_string(f)`

### Command-Line Args
`get_argument_count()`, `get_argument(index)`

### FFI (Dynamic Library Loading)
`ep_dlopen(path)` — load .dylib/.so, returns handle
`ep_dlsym(handle and name)` — find symbol, returns function pointer
`ep_dlclose(handle)` — close library handle
`ep_dlcall0(fn)` through `ep_dlcall10(fn and a1 ... and a10)` — call function pointer with 0-10 integer args
`ep_dlcall_f0(fn)` through `ep_dlcall_f6(fn and f1 ... and f6)` — call function pointer with 0-6 float args

All FFI functions work with `long long` arguments. Pointers and integers are passed directly. Strings must be passed as their `long long` representation (which is already how ErnosPlain stores them).

### CLI Subcommands

```bash
# Compile, verify, and run (full dual-compiler parity in both `ernos` and `epc`)
ernos program.ep                                       # Compile to ./program, then run
ernos program.ep --verify --check-proofs --check-overflow --no-axioms  # Strict verification + ErnosTT audit + overflow (E0057) + zero-axiom (E0056)
ernos program.ep --verify --emit-proofs --emit-smt     # Dump proof certificates & SMT-LIB2 VCs (--smt=auto|z3|cvc5|off)
ernos program.ep --verify --emit-mir-opt               # Proof-carrying MIR optimizer + translation validation
ernos program.ep --native --verify --verify-native --check-overflow    # ARM64/x86-64 native assembly + full-CFG MachineModel validation
ernos program.ep --no-gc --verify --asan               # Deterministic zero-GC ownership (0 GC roots, E0037/E0058/E0059, deep RAII, 0 leaks)
ernos --check --diag-format=json program.ep            # Machine-readable diagnostics, holes (E0050), verification stats
ernos lsp                                              # JSON-RPC 2.0 LSP server (self-hosted equivalent: `epc --lsp`)

# C header binding generation
ernos bind header.h [-o bindings.ep] # Parse C header → ErnosPlain bindings

# Cross-language transpilation
ernos transpile file.py [-o out.ep]  # Python → ErnosPlain
ernos transpile file.c [-o out.ep]   # C → ErnosPlain
ernos transpile file.js [-o out.ep]  # JavaScript → ErnosPlain

# Other
ernos --version                      # Show version
ernos --list-builtins                # List all builtin functions
ernos check file.ep                  # Full static validation without codegen
```

---

## Verification Protocol

Before committing ANY change, run this sequence IN ORDER:

```bash
# 1. Rust build — zero warnings, zero errors
cargo build --release 2>&1 | tail -3

# 2. All tests pass — zero failures
./run_tests.sh

# 3. Self-hosting gate (MANDATORY when type checker/codegen/parser changed)
cargo run -- epc.ep && ./epc tests/test_basic_math.ep && ./test_basic_math

# 4. Formal verification, full parity, native, and check-only safety gates
bash tests/run_full_parity_gate.sh
bash tests/run_rattle_parity_gate.sh
bash tests/run_contracts_gate.sh
bash tests/run_native_gate.sh
bash tests/run_check_gate.sh
```

If ANY step fails, the change is not ready. Fix it before committing. Do not commit with known failures.

---

## Architecture Notes & Boundaries

1. **All values are `long long`** — Float is supported via bit-preserving IEEE-754 `double` operations, `int_to_float`/`float_to_int`/`float_to_string` conversions, and `ep_dlcall_f0`–`ep_dlcall_f6` for C FFI functions taking/returning doubles
2. **Single-file compilation** — the import system flattens everything into one C file with canonical `realpath` resolution and per-module `private` visibility mangling
3. **MonoType::Any for untyped containers** — typed `List<T>` and `Map<K, V>` propagate element/value types, while bare untyped `List`/`Map` fall back to `Any` to support heterogeneous containers
4. **Mutable closure captures (`EpCell`)** — closures capturing outer variables that are mutated automatically box those bindings into shared `EpCell` cells (in both `ernos` and `epc`, with `ep_nogc_drop_cell` in zero-GC mode)
5. **Default GC vs. Zero-GC Ownership (`--no-gc` / `Without GC.`)** — Default mode uses generational stop-the-world mark-and-sweep (`ep_gc_mutex`); `--no-gc` / `Without GC.` compiles with 0 GC roots, exclusive `mut borrow` checking (`E0037`), linear/affine move checking (`E0058`), static leak-freedom (`E0059`), deep recursive RAII destructors (`ep_nogc_drop_struct_*`, `ep_nogc_drop_enum_*`, `ep_nogc_drop_list_deep`, `ep_nogc_drop_map_deep`, `ep_nogc_drop_str`, `ep_nogc_drop_closure`, `ep_nogc_drop_cell`), and exit-time `ep_nogc_assert_zero_leaks()`
6. **Dynamic thread registry** — concurrent threads grow dynamically (no fixed 256-thread cap; verified with 270+ concurrent threads in `tests/run_full_parity_gate.sh`)
7. **Platform & environmental boundaries** — macOS ARM64/x86-64 and Linux (`x86_64`/`aarch64`) are live-verified end-to-end. Win32 `#ifdef _WIN32` runtime paths (`runtime/ep_runtime.c`) are statically audited and hardened, but live Windows binary execution requires a Windows host/runner (cannot run natively on macOS). See `THREAT_MODEL.md` for external TCB boundaries (host OS kernel, external `clang`/linker, CPU silicon).
8. **Namespace imports** — `import "module" as alias` adds `alias_` prefixed function names while enforcing `private` visibility encapsulation
9. **HOF with named functions** — named functions and `EpClosure*` values share unified indirect-call dispatch via `EP_CLOSURE_MAGIC`
10. **Concurrency scale** — channels, task groups, and multi-worker spawns synchronize with the generational GC's dynamic thread registry and remembered set
11. **Send/Sync checking** — spawn arguments and channel values must be Send. `Ref(T)` (borrowed references) are NOT Send (`E0036`). `Struct`/`Enum`/`List` are Send (owned values). All primitives are Send+Sync.
12. **NLL borrow checker & exclusive `mut borrow`** — borrows expire at their last use statement position (non-lexical lifetimes), not at scope end. Shared `borrow` supports auto-deref / implicit auto-borrow, and exclusive `mut borrow` enforces aliasing & immutability (`E0037`) in both `ernos` and `epc`.
13. **Verification & proof scope** — Built-in `ErnosTT` (in both `src/proof_kernel.rs` and self-hosted `ep_proof_kernel.ep`) covers LIA (Fourier-Motzkin + Farkas multipliers + GCD cuts), NIA (squares, signs, monotonicity), exact `i128` 64-bit signed overflow checking (`--check-overflow`, `E0057`), structural enum induction, mutable list framing, IEEE-754 float intervals, `--no-axioms` (`E0056`), midpoint divisions, quantifiers, and Tarjan SCC termination (`E0055`); arbitrary higher-degree polynomials can be routed to `--smt=auto|z3|cvc5`. See `THREAT_MODEL.md`.

---

## Bridge Libraries

Pre-built bindings for popular C libraries using the FFI system. Located in `stdlib/bridge/`:

| Module | Library | Category |
|---|---|---|
| `raylib.ep` | raylib | Graphics, input, audio |
| `sdl2.ep` | SDL2 | Multimedia, windowing |
| `ncurses.ep` | ncurses | Terminal UI |
| `cairo.ep` | cairo | 2D vector graphics |
| `libpng.ep` | libpng | PNG image I/O |
| `stb_image.ep` | stb_image | Image loading |
| `miniaudio.ep` | miniaudio | Cross-platform audio |
| `libsndfile.ep` | libsndfile | Audio file I/O |
| `curl.ep` | libcurl | HTTP client |
| `openssl.ep` | OpenSSL | TLS, crypto |
| `libsodium.ep` | libsodium | Modern cryptography |
| `zlib.ep` | zlib | Compression |
| `sqlite.ep` | SQLite3 | Embedded database |
| `jansson.ep` | Jansson | JSON parsing |
| `expat.ep` | expat | XML parsing |
| `pcre.ep` | PCRE2 | Regex |
| `libgit2.ep` | libgit2 | Git operations |
| `libuv.ep` | libuv | Async I/O, event loop |
| `lmdb.ep` | LMDB | Key-value database |

Usage: `import "stdlib/bridge/sqlite"` — all functions use `ep_dlopen`/`ep_dlsym` at runtime, so the library must be installed on the target system.

---

## File Naming Conventions

- Source files: `snake_case.ep`
- Test files: `tests/test_feature_name.ep` with optional `tests/test_feature_name.expected`
- Stdlib modules: `stdlib/module_name.ep`
- Self-hosted compiler (15 modules): `epc.ep`, `ep_i18n.ep`, `ep_i18n_tables.ep`, `ep_lexer.ep`, `ep_parser.ep`, `ep_proof_kernel.ep`, `ep_mir.ep`, `ep_smt.ep`, `ep_check.ep`, `ep_optimizer.ep`, `ep_codegen.ep`, `ep_native.ep`, `ep_lsp.ep`, `ep_emit_prose.ep`, and generated `ep_runtime_gen.ep`
- Generated C: `filename_compiled.c` (temporary, cleaned up by compiler)
- Generated binary: `./dirname/filename` (next to source file, same stem)

---

## When Making Changes

### Adding a new builtin function
1. Register the type signature in `type_check.rs` (`register_builtins`)
2. Implement the C function body in `codegen.rs` (in the runtime emission section)
3. Register it in `codegen.rs` `func_return_types` map
4. Add it to the `is_builtin_or_runtime_func` filter
5. Write a test in `tests/`
6. Update AGENT.md builtin reference
7. Run ALL verification gates

### Adding new syntax
1. Add token(s) in `token.rs`
2. Add lexer rule(s) in `lexer.rs`
3. Add AST node(s) in `ast.rs`
4. Add parser rule(s) in `parser.rs`
5. Add type checking in `type_check.rs`
6. Add borrow checking in `borrow_check.rs` (if heap-allocating)
7. Add C codegen in `codegen.rs`
8. Add native codegen in `native_codegen.rs` and `x86_64_codegen.rs` (or return unsupported error)
9. Write tests, update spec, update AGENT.md, update LANGUAGE_REFERENCE.md
10. Run ALL verification gates including self-hosting

### Modifying the type checker
- The type checker uses Hindley-Milner unification with let-polymorphism (generalization + instantiation), explicit generics (`<T>`), trait associated types (`type Item`), dynamic trait objects (`any <Trait>` / `dyn <Trait>`), and `borrow` auto-deref / implicit auto-borrow in `src/type_check.rs` (mirrored in `ep_check.ep`)
- `MonoType` is the core type enum (`Int`, `Float`, `Bool`, `Str`, `DynStr`, `Any`, `List`, `Map`, `Struct`, `Enum`, `TraitObj`, `Fun`, `Var`, `Unit`, `Ref`, `Future`)
- `MonoType::is_send()` — returns true if the type can be safely transferred across thread boundaries
- `MonoType::is_sync()` — returns true if the type can be safely shared between threads
- `Ref(T)` is NOT Send — borrowed references cannot cross thread boundaries
- Spawn arguments and channel sends are checked for Send safety (error code E0036)
- `Substitution` maps type variables to concrete types
- `unify()` is the unification function — it resolves type constraints
- `Any` is the top type — it unifies with everything
- Changing type signatures of builtins can cascade — ALWAYS run self-hosting gate

### Modifying the GC / runtime
- The GC root stack is `__thread` (thread-local)
- `ep_gc_push_root` / `ep_gc_pop_roots` are per-thread
- `ep_gc_mark` walks ALL threads' root stacks (under `ep_thread_registry_mutex`)
- `ep_gc_maybe_collect` is called after every N allocations
- If you change the runtime, you change the behavior of ALL compiled programs
- Test with concurrency programs (channel stress, multi-worker) — GC bugs manifest under concurrent load
- Minor collections deliberately skip the conservative C-stack scan; they rely on the precise shadow stacks + the write-barrier remembered set. `ep_gc_mark_object_minor` guards every remembered-set entry with `ep_gc_table_get` (skips freed pointers), and `ep_gc_unregister` removes freed pointers from both the table and the remembered set under `ep_gc_mutex`. `tests/test_gc_remembered_uaf.ep` is the ASAN regression guard for this path — compile it `--asan` after any GC change.

---

## Collaboration Protocol for Human-AI Teams

### Before Starting Any Work
1. Read this file completely
2. Read the implementation plan or task description completely
3. Ask clarifying questions BEFORE coding — not after
4. State your understanding of the task back to the human

### During Work
1. Show real terminal output for every claim
2. If you hit a blocker, stop and report with evidence
3. Never silently skip an item — if you can't do it, say so
4. Commit frequently with descriptive messages

### After Completing Work
1. Run ALL verification gates
2. Report exactly what was done, what was tested, what passed
3. Report anything that was NOT done and why
4. Update documentation (AGENT.md, spec, LANGUAGE_REFERENCE.md, README.md) to reflect changes

---

## Architecture for AI-Built Systems

Ernos is designed to be a language that AI coding agents can work with reliably. These principles apply to all code written in or for Ernos:

### Explicit Over Implicit
- Every function signature should declare parameter types when non-obvious
- Every return type should be declared for public-facing functions
- Every struct field should have a type annotation
- No "magic" behavior — if something happens, it should be visible in the code

### Verifiable Over Clever
- Prefer simple, readable code over clever optimizations
- Every function should be testable in isolation
- No hidden state mutations — if a function changes something, it should be obvious
- Error paths should be explicit, not swallowed

### Complete Over Partial
- Every function must handle all its input cases
- Every enum `check` block must handle all variants
- Every error must produce a useful message
- No TODO/FIXME/HACK comments in committed code — either fix it or file an issue
