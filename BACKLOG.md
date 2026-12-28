# rs-apx Implementation Backlog

Implementation plan and architectural roadmap for `rs-apx`, a zero-dependency Rust client implementation of APX (AUTOSAR Port eXchange).

> [!NOTE]
> **Target Specifications:**
> * [APX IDL v1.3](https://apx.readthedocs.io/en/latest/specifications/idl/apx_idl_13.html)
> * [APX VM v2.1](https://apx.readthedocs.io/en/latest/specifications/vm/vm2_1.html) & [APX Data Serialization Rules](https://apx.readthedocs.io/en/latest/specifications/vm/serialization_rules.html)
> * [NumHeader](https://apx.readthedocs.io/en/latest/specifications/protocols/numheader.html) (`NumHeader16` / `NumHeader32`)
> * [RemoteFile v1.1](https://apx.readthedocs.io/en/latest/specifications/protocols/remotefile1_1.html) (`RMFP/1.1`)
>
> **Reference Implementations:** `c-apx` (`v0.4.x`, C99 reference & server daemon) and `py-apx` (`v0.5.x`, modern decoupled Python client).
>
> **Core Engineering Principles:**
> * **Zero third-party dependencies:** Keep `[dependencies]` empty in `Cargo.toml`; rely exclusively on the Rust language and `std`.
> * **Safe, idiomatic Rust:** Enforce `#![forbid(unsafe_code)]`, use algebraic enums and `Result<T, ApxError>`, and leverage the borrow checker and `Send`/`Sync` for compile-time thread safety.
> * **Client-focused runtime:** Implement the full APX client stack capable of interoperating with `c-apx`'s `apx-server` over TCP and UNIX domain sockets.
> * **Incremental, isolated build order:** Start with the isolated parsers and semantic model, then the binary serializer/deserializer, followed by the VM, RemoteFile protocol, runtime, and finally sockets & the high-level `Client`.

---

## Key Architectural Decisions

### 1. Variant / Data Representation (`apx::value::Value`)

As described in [APX VM v2.1](https://apx.readthedocs.io/en/latest/specifications/vm/vm2_1.html), the VM packs and unpacks an in-memory *variant* tree compatible with scalars, arrays, and records (C uses `dtl_type`; Python uses native `int`, `bool`, `str`, `bytes`, `list`, `dict`).

Unlike C, Rust has tagged unions (`enum`) built directly into the language. A native `enum Value` gives us zero-dependency, memory-safe, heap-minimal dynamic values with compile-time exhaustiveness checking.

#### Recommended Representation

```rust
use std::collections::BTreeMap;

#[derive(Debug, Clone)]
pub enum Value {
    None,
    Bool(bool),
    Int(i64),
    UInt(u64),
    String(String),
    Bytes(Vec<u8>),
    Array(Vec<Value>),
    Record(BTreeMap<String, Value>),
}
```

#### Why This Design?

| Design Choice | Rationale |
|---|---|
| **`Int(i64)` + `UInt(u64)`** instead of 8 separate `U8`..`I64` variants | Mirrors `dtl_sv_t` (`i64`/`u64`) and avoids friction when parsing IDL initializers (where `=42` has no bit-width until type resolution) or passing untyped Rust literals (`42` defaults to `i32`). Keeps full signed (`i64::MIN..=i64::MAX`) and unsigned (`0..=u64::MAX`) ranges. Exact width and `(lower, upper)` bounds are validated during packing via `TryFrom`. |
| **Why not `Int(i128)`?** | `i128` has 16-byte alignment on most 64-bit targets, which pads an enum containing 24-byte `Vec`/`String` fields up to **48 bytes** instead of **32 bytes**. `Int(i64)` + `UInt(u64)` keeps `size_of::<Value>() == 32` with 8-byte alignment. Implementing custom `PartialEq` so non-negative `Int(n)` equals `UInt(n)` avoids test surprises like `Value::from(42) == unpacked_u16`. |
| **`String` for both `a` (Latin-1) and `A` (UTF-8)** | Rust `String` is always valid UTF-8, which natively represents every Unicode code point including all of ISO-8859-1 (`U+0000..=U+00FF`). When packing `a` (`CHAR`), each `char` is checked against `<= 0xFF` and emitted as a single byte; when unpacking `a`, each byte `b` converts cleanly via `b as char`. When packing/unpacking `A` (`CHAR8`), UTF-8 bytes are validated directly with `std::str::from_utf8`. |
| **`Bytes(Vec<u8>)` for `B` (`BYTE` arrays)** | Avoids boxing every byte as a 32-byte `Value::UInt` inside `Vec<Value>`, keeping binary blobs (`B[N]`, `B[N*]`) compact and fast. |
| **`BTreeMap<String, Value>` for `Record`** | Only 24 bytes inline (no extra `Box` needed, unlike 48-byte `HashMap`), gives deterministic key ordering for tests/debugging, and provides clean `O(log n)` lookup by field name for `RECORD_SELECT`. |
| **Ergonomic Rust conversions** | Implement `From<bool>`, `From<u8..u64>`, `From<i8..i64>`, `From<&str>`, `From<String>`, `From<&[u8]>`, `From<Vec<u8>>`, `From<Vec<Value>>`, and `From<BTreeMap<String, Value>>` for `Value`, plus `TryFrom<Value>` / accessor methods (`as_u16()`, `as_i32()`, `as_str()`, `as_bytes()`, `get("field")`) so callers can write `client.write("Speed", 120u16)?` and `let speed: u16 = client.read_as("Speed")?;`. |

### 2. Zero-Dependency Module Layout (`src/`)

Mirroring the clean layered dependency hierarchy of `py-apx` `v0.5.0`, adapted to idiomatic Rust modules:

```text
src/
├── lib.rs                    # Crate root, #![forbid(unsafe_code)], public re-exports
├── error.rs                  # ApxError enum, Result<T> alias, wire error code mapping
├── value.rs                  # Variant data representation (Value) & From/TryFrom impls
├── model.rs                  # Semantic IDL model (Node, DataType, Port, DataElement, ...)
├── writer.rs                 # Canonical APX/1.3 IDL text writer
├── numheader.rs              # NumHeader16 / NumHeader32 framing codecs
├── client.rs                 # High-level thread-safe Client API & O(1) port-ID callbacks
│
├── parser/                   # Zero-dep hand-written APX IDL v1.3 parsers
│   ├── mod.rs
│   ├── base.rs               # Cursor/scanner, comments, Name/ScopedName, JSON string literals
│   ├── signature.rs          # Data signature parser (primitives, limits, arrays, records, T[...])
│   ├── attribute.rs          # Type (VT, RS) & port (=init, P, Q[n]) attribute parsers
│   ├── node.rs               # Full .apx document parser & node finalizer
│   └── upgrade.rs            # Optional APX/1.2 detection & upgrade helper
│
├── vm/                       # APX VM v2.1 serialization engine & bytecode compiler
│   ├── mod.rs
│   ├── serializer.rs         # WriteBuffer (padded_next) & Serializer state machine
│   ├── deserializer.rs       # ReadBuffer (padded_next) & Deserializer state machine
│   ├── program.rs            # VM v2.1 program header, opcodes, Encoder & Decoder
│   ├── compiler.rs           # DataElement / Port -> VM v2.1 bytecode compiler
│   └── machine.rs            # VirtualMachine execution engine
│
├── remotefile/               # RemoteFile v1.1 wire protocol & virtual file manager
│   ├── mod.rs
│   ├── protocol.rs           # Greeting, AddressHeader, FileInfo, control commands
│   ├── file.rs               # Virtual File state & handlers
│   ├── file_map.rs           # 1GB local/remote virtual address space lookup
│   └── file_manager.rs       # Decoupled FileManager state machine & fragment reassembly
│
├── runtime/                  # Live node/port state bound to virtual files
│   ├── mod.rs
│   ├── byte_port_map.rs      # Binary-search byte offset <-> port ID map
│   ├── node_data.rs          # Thread-safe .apx/.out/.in/.cout/.cin buffers + VM hooks
│   ├── node_instance.rs      # Compiled NodeInstance & PortInstance
│   └── node_manager.rs       # Multi-node lifecycle & remote file routing
│
└── transport/                # Pure-std socket & test transports
    ├── mod.rs                # Transport trait & ReconnectConfig
    ├── test_connection.rs    # Deterministic in-memory transport for unit tests
    └── socket.rs             # Pure-std TcpConnection & #[cfg(unix)] UnixConnection
```

### 3. Zero-Dependency Networking & Concurrency

Rust's `std` provides `TcpStream` (all platforms) and `std::os::unix::net::UnixStream` (`#[cfg(unix)]`), but intentionally omits a cross-platform `poll`/`epoll` wrapper. To stay 100% zero-dependency without `libc`, `mio`, or `tokio`:

* **Split reader/writer threads via `try_clone()`**: Clone the connected `TcpStream`/`UnixStream` into a dedicated blocking reader thread and a dedicated writer thread fed by `std::sync::mpsc::channel<Vec<u8>>`.
* **Clean shutdown**: Calling `stream.shutdown(Shutdown::Both)` immediately unblocks the reader thread and closes the writer channel cleanly without polling timeouts.
* **Deadlock prevention (matching `c-apx` invariant)**: Never invoke user callbacks while holding any internal `Mutex`. Always snapshot callback handles/data under the lock, drop the guard, then invoke the callback.

### 4. Error Handling (`ApxError`)

Define a single `#[derive(Debug, Clone, PartialEq, Eq)] pub enum ApxError` implementing `std::fmt::Display` and `std::error::Error` (no external error crates), plus `pub type Result<T> = std::result::Result<T, ApxError>;`. Include explicit conversions to/from the normative `u32` APX error codes used in `RMF_CMD_NACK` (e.g., `APX_PARSE_ERROR = 3`, `APX_INVALID_NAME_ERROR = 61`, `APX_VALUE_RANGE_ERROR = 68`).

---

# Phase 0 — Crate Setup, Core Types & Variant System (`v0.1.0-alpha.1`) (Completed)

Set up the library crate structure, core enums, error types, and the `Value` variant representation.

* [x] **Library Crate Setup**:
  * Convert `rs-apx` into a library crate (`[lib] name = "apx"` in `Cargo.toml`, matching `import apx` in `py-apx`) with `src/lib.rs` and `#![forbid(unsafe_code)]`, removing the placeholder `src/main.rs`.
  * Verify `cargo test`, `cargo clippy --all-targets -- -D warnings`, and `cargo fmt --check` pass cleanly on the skeleton.
* [x] **Core Enums & Error Type (`src/error.rs`, `src/lib.rs`)**:
  * Define `PortType` (`Require`, `Provide`), `SizeType` (`UInt8`, `UInt16`, `UInt32`), and `TypeCode` (`UInt8`, `UInt16`, `UInt32`, `UInt64`, `Int8`, `Int16`, `Int32`, `Int64`, `Char`, `Char8`, `Char16`, `Char32`, `Bool`, `Byte`, `Record`, `TypeRefId`, `TypeRefName`, `TypeRefResolved`).
  * Implement `ApxError` covering parse errors (with optional line/column context), value/range/length errors, VM/program errors, buffer boundary errors, RemoteFile protocol errors, NACK errors (`code`, `node_name`), and I/O errors.
  * Implement `ApxError::wire_code() -> u32` and `ApxError::from_wire_code(u32)` matching [RemoteFile v1.1 Error Codes](https://apx.readthedocs.io/en/latest/specifications/protocols/remotefile1_1.html).
* [x] **Variant Data Representation (`src/value.rs`)**:
  * Implement `enum Value` (`None`, `Bool(bool)`, `Int(i64)`, `UInt(u64)`, `String(String)`, `Bytes(Vec<u8>)`, `Array(Vec<Value>)`, `Record(BTreeMap<String, Value>)`).
  * Implement custom `PartialEq` handling cross-sign equality for non-negative integers (`Int(n) == UInt(n)` when `n >= 0`).
  * Implement `From<...>` constructors and `TryFrom<Value>` / typed helper methods (`as_u8`..`as_u64`, `as_i8`..`as_i64`, `as_bool`, `as_str`, `as_bytes`, `as_array`, `as_record`, `get_field`).
  * Add unit tests verifying conversions, boundary checks (`i64::MIN`, `u64::MAX`), equality, and nested record/array construction.

---

# Phase 1 — Semantic IDL Model, Parsers & Writer (`v0.1.0-alpha.2`) (Completed)

Build the isolated APX IDL v1.3 semantic model, hand-written parsers (zero regex dependencies), node finalizer, and canonical IDL text writer.

* [x] **Semantic IDL Model (`src/model.rs`)**:
  * Define `DataElement` (name, `TypeCode`, optional `(lower_limit, upper_limit)` using `i64`/`u64` or typed `Limits` enum, `array_len: Option<u32>`, `is_dynamic_array: bool`, child `elements: Vec<DataElement>`, `type_ref`).
  * Define `Computation` enum (`ValueTable { lower_limit, upper_limit, values }`, `RationalScaling { lower_limit, upper_limit, offset, numerator, denominator, unit }`), `TypeAttributes`, and `PortAttributes` (`init_value: Option<Value>`, `is_parameter: bool`, `queue_length: u32`).
  * Define `DataSignature`, `DataType`, `Port`, and `Node` (including a lightweight programmatic builder API analogous to `apx.base.Node` in `py-apx`).
  * Implement `Node::finalize(sort: bool)`: resolve `T[index]` and `T["ScopedName"]` type references (detecting missing or cyclic references), expand `effective_element` (rejecting unsupported array-of-array), derive and validate typed `proper_init_value` from parsed initializers (including Latin-1 / UTF-8 string validation and dynamic array `{}` rules), and optionally sort types/ports by name.
* [x] **Scanner & Lexical Helpers (`src/parser/base.rs`)**:
  * Implement a lightweight byte/char cursor over `&str` with line/column tracking.
  * Enforce APX IDL v1.3 input rules: reject embedded NUL (`\0`) bytes, strip `#` comments outside quoted strings, support `\n` and `\r\n`.
  * Validate flat `Name` (`[A-Za-z0-9_-]+`) vs hierarchical `ScopedName` (`/` or `.` separated non-empty `Name` segments, rejecting leading/trailing/consecutive separators).
  * Parse decimal integers, negative integers, `0x...` hex integers, floating-point numbers (for `RS` offsets), and RFC-8259 JSON `StringLiteral`s (including `\"`, `\\`, `\/`, `\b`, `\f`, `\n`, `\r`, `\t`, `\uXXXX`, and UTF-16 surrogate pairs, rejecting unescaped control chars `U+0000..=U+001F` and `U+007F`).
* [x] **Data Signature Parser (`src/parser/signature.rs`)**:
  * Parse all APX IDL v1.3 primitives (`c`, `C`, `s`, `S`, `l`, `L`, `q`, `Q`, `a`, `A`, `b`, `B`; recognize `u`/`U` as reserved/unsupported).
  * Parse optional `(lower, upper)` limits (validating bounds against underlying type range and `lower <= upper`).
  * Parse fixed `[N]` and dynamic `[N*]` array lengths.
  * Parse type references `T[index]` and `T["ScopedName"]` with optional array suffix (`T[0][8]`, `T["Foo"][8*]`).
  * Parse recursive record definitions `{"Field1"S"Field2"{...}}` and arrays/dynamic arrays of records (`{...}[N]`, `{...}[N*]`), rejecting empty records `{}`.
* [x] **Attribute Parser (`src/parser/attribute.rs`)**:
  * Parse type attributes: `VT(...)` (0-indexed, custom offset, range mapping, and comma-separated multiple `VT`s) and `RS(lower, upper, offset, num, den, "unit")` (rejecting `denominator == 0`).
  * Parse port attributes in any order: `=init` (integers, hex, strings, nested `{...}` record/array initializers, empty `{}`), `P` (parameter), and `Q[n]` (queue length).
* [x] **Document / Node Parser (`src/parser/node.rs`)**:
  * Parse `APX/1.3` header (and detect `APX/1.2` with a clear `VersionError`), single `N"..."` declaration, `T"..."` declarations, and `R"..."`/`P"..."` port declarations with optional `:` attributes (rejecting trailing `:` with no attributes and duplicate type/port names).
  * Provide `NodeParser::parse_str(&str) -> Result<Node>` and `NodeParser::parse_reader<R: Read>(R) -> Result<Node>`.
* [x] **APX IDL Text Writer (`src/writer.rs`)**:
  * Serialize a finalized or unfinalized `Node` back to canonical `APX/1.3` text (including JSON-escaped string literals, limits, dynamic arrays, records, `VT`/`RS`, and port attributes).
  * Verify round-trip parity (`parse -> write -> parse`) and port parser test cases from `c-apx` (`testsuite_signature_parser.c`, `testsuite_attribute_parser.c`, `testsuite_parser.c`) and `py-apx`.
* [ ] *(Optional)* **APX/1.2 Upgrade Helper (`src/parser/upgrade.rs`)**:
  * Inspect legacy `APX/1.2` definitions for `u`/`U` 64-bit types and non-ASCII `a` string initializers, with optional auto-upgrade to `APX/1.3`.

---

# Phase 2 — Binary Serializer & Deserializer (`v0.1.0-alpha.3`) (Completed)

Implement the isolated binary serialization/deserialization engine conforming to [APX Data Serialization Rules](https://apx.readthedocs.io/en/latest/specifications/vm/serialization_rules.html).

* [x] **Buffer Primitives with Deterministic Slot Padding**:
  * `WriteBuffer<'a>` wrapping `&'a mut [u8]` with `write_pos`, `padded_write_pos: Option<usize>`, `prepare_for_buffer_write()`, and bounds-checked writes.
  * `ReadBuffer<'a>` wrapping `&'a [u8]` with `read_pos`, `padded_read_pos: Option<usize>`, `prepare_for_buffer_read()`, and bounds-checked reads.
* [x] **Binary Serializer (`src/vm/serializer.rs`)**:
  * Implement stack-based `Serializer` / `SerializerState` supporting nested records and arrays of records without unsafe code or self-referential pointers (using a `Vec<SerializerState>` frame stack).
  * Pack all unsigned/signed scalars (`UINT8`..`UINT64`, `INT8`..`INT64`) in little-endian byte order using Rust's `to_le_bytes()`.
  * Pack `BOOL` (`0x00` / `0x01`) and `BYTE` (scalar, fixed `B[N]`, dynamic `B[N*]`).
  * Pack `CHAR` (Latin-1 `<= 0xFF` check) and `CHAR8` (UTF-8 byte length check): fixed strings zero-padded to capacity `N`; dynamic strings with 1/2/4-byte LE length prefix and `padded_next` slot advancement.
  * Pack fixed arrays (`T[N]`), dynamic arrays (`T[N*]` with 1/2/4-byte LE length prefix and `padded_next`), records (`record_select`, `record_end`), nested records, and fixed/dynamic arrays of records (`array_next`).
  * Implement `check_value_in_range` for scalar and array limits (supporting signed `i64` and unsigned `u64` bounds).
* [x] **Binary Deserializer (`src/vm/deserializer.rs`)**:
  * Implement stack-based `Deserializer` / `DeserializerState` producing `Value`.
  * Unpack all unsigned/signed scalars in little-endian byte order (`from_le_bytes()`), `BOOL` (`0x00` -> `false`, non-zero -> `true`), and `BYTE` -> `Value::Bytes`.
  * Unpack `CHAR` (Latin-1 byte -> `char`) and `CHAR8` (`std::str::from_utf8` validation -> `ValueLength`/`ValueConversion` error on invalid UTF-8), stripping trailing NUL padding on fixed-length strings and honoring `padded_next` on dynamic strings.
  * Unpack fixed/dynamic arrays, records (`BTreeMap<String, Value>`), nested records, and fixed/dynamic arrays of records (`array_next`).
  * Implement post-unpack `check_value_range` for scalars and arrays.
* [x] **Wire-Compatibility Unit Tests**:
  * Port test suites from `c-apx` (`testsuite_vm_serializer.c`, `testsuite_vm_deserializer.c`) and `py-apx` covering all primitive types, edge values, strings, dynamic slot padding (`padded_next`), nested records, arrays of records, and error paths.

---

# Phase 3 — APX VM v2.1 Compiler & Virtual Machine (`v0.1.0-alpha.4`) (Completed)

Implement bytecode program encoding/decoding, the IDL-to-bytecode compiler, and the VM execution loop per [APX VM v2.1](https://apx.readthedocs.io/en/latest/specifications/vm/vm2_1.html).

* [x] **Program Header & Instruction Codec (`src/vm/program.rs`)**:
  * Define `ProgramType` (`Pack`, `Unpack`), `ProgramHeader` (`major`, `minor`, `program_type`, `max_data_size`, `is_dynamic`, `is_queued`, optional `element_size`/`queue_size_type`), `OpCode` (`Pack=0`, `Unpack=1`, `DataSize=2`, `DataCtrl=3`, `FlowCtrl=4`), and `Variant` constants.
  * Implement `ProgramEncoder` (base header `0x32 0x31`, flags byte, 1/2/4-byte LE `max_data_size`, queued `DATA_SIZE` extension, instruction headers, array lengths, null-terminated ASCII field names, LE limit pairs).
  * Implement `ProgramDecoder` (safe slice cursor, header validation, instruction decoding, and saved mark stack for `ARRAY_NEXT` loops in nested arrays of records).
* [x] **Bytecode Compiler (`src/vm/compiler.rs`)**:
  * Compile finalized `Port` / `DataElement` trees into `Vec<u8>` PACK and UNPACK programs.
  * Emit `LIMIT_CHECK_*` **before** `PACK` instructions and **after** `UNPACK` instructions per VM v2.1 rules.
  * Compute exact static `max_data_size` (including dynamic length prefixes and queued port headers) and set `DYNAMIC_DATA` / `QUEUED_DATA` header flags accurately.
* [x] **Virtual Machine (`src/vm/machine.rs`)**:
  * Implement `VirtualMachine` combining `ProgramDecoder`, `Serializer`, and `Deserializer`.
  * Provide `pack(&mut self, program: &[u8], value: &Value, out: &mut [u8]) -> Result<usize>` and `unpack(&mut self, program: &[u8], input: &[u8]) -> Result<Value>`.
  * Verify `ARRAY_NEXT` loop jumping for fixed and dynamic arrays of records (including nested records containing dynamic arrays).
* [x] **Cross-Implementation Verification**:
  * Port `testsuite_compiler_pack.c`, `testsuite_compiler_unpack.c`, `testsuite_vm_pack.c`, and `testsuite_vm_unpack.c` test vectors from `c-apx` and verify byte-for-byte identical bytecode and packed payloads against `py-apx`.

---

# Phase 4 — NumHeader Framing & RemoteFile v1.1 Protocol (`v0.1.0-alpha.5`) (Completed)

Implement the transport-agnostic framing and virtual memory synchronization layer per [NumHeader](https://apx.readthedocs.io/en/latest/specifications/protocols/numheader.html) and [RemoteFile v1.1](https://apx.readthedocs.io/en/latest/specifications/protocols/remotefile1_1.html).

* [x] **NumHeader Framing (`src/numheader.rs`)**:
  * Implement `NumHeaderFormat` (`Short16` / `Long32`).
  * Implement `encode_numheader16` / `decode_numheader16` (including the long-form range extension `32,768..=32,895`).
  * Implement `encode_numheader32` / `decode_numheader32` (`0..=2,147,483,647`).
  * Return a clean `Incomplete` indicator when a streaming buffer has not yet received enough bytes for the header or full payload.
* [x] **RemoteFile v1.1 Wire Codecs (`src/remotefile/protocol.rs`)**:
  * Implement `Greeting` (`RMFP/1.1\n`, `Message-Size: 16|32` / legacy `NumHeader-Format` alias, enforcing <= 127 byte limit).
  * Implement `AddressHeader` encoding/decoding (2-byte low form `0..=16,383`, 4-byte high form `16,384..=0x3FFFFFFF`, `HIGH_BIT`, `MORE_BIT`).
  * Implement `FileInfo` (`address`, `size`, `file_type`, `digest_type`, `digest_data`, `name`) and control command codecs (`Ack`, `Nack`, `PublishFile`/`FileInfo`, `RevokeFile`, `OpenFile`, `CloseFile`, `AcceptHeader`, `HeartbeatRequest`/`Response`, `PingRequest`/`Response`).
* [x] **Virtual File Layer & `FileManager` (`src/remotefile/file.rs`, `file_map.rs`, `file_manager.rs`)**:
  * Implement `File` metadata & open/closed state (`.apx`, `.out`, `.in`, `.cout`, `.cin` APX file types).
  * Implement `FileMap` managing the 1GB local (`0x00000000..=0x3FFFFBFF`) and remote (`0x00000000..=0x3FFFFFFF`) address spaces with automatic address allocation (64KB-aligned or packed per `c-apx`/`py-apx` convention) and `O(log n)` address-range lookup via `BTreeMap`.
  * Implement decoupled `FileManager` state machine:
    * `start_handshake()` -> send `RMFP/1.1` greeting; wait for `RMF_CMD_ACCEPT_HEADER` (`connection_id`).
    * Enforce Normative Rules 1 & 2 (reject writes to unopened/out-of-bounds data files and invalid control-area writes).
    * Outgoing chunking/fragmentation (`max_chunk_size`, setting `MORE_BIT = 1` until final fragment).
    * Incoming stream framing + `FragmentReceiver` reassembly (verifying contiguous fragment addresses and max receive size).
    * `reset_session()` preserving registered local files while clearing remote files and receive buffers for clean reconnects.
    * Structured event output (either returned `Vec<FileManagerEvent>` or callbacks) so `FileManager` has zero OS/socket dependencies and is 100% unit-testable.

---

# Phase 5 — Node Runtime (`v0.1.0-alpha.6`) (Completed)

Bind compiled APX nodes and VM programs to RemoteFile virtual files.

* [x] **Byte-to-Port Offset Map (`src/runtime/byte_port_map.rs`)**:
  * Implement `BytePortMap` with `offset_of(port_id)`, `size_of(port_id)`, `lookup(offset)`, and `lookup_range(offset, size)` using `slice::partition_point` (`O(log n)`).
* [x] **Node Data Buffers (`src/runtime/node_data.rs`)**:
  * Manage `.apx`, `.out`, `.in`, `.cout`, and `.cin` byte buffers under `Mutex`.
  * Pack provide-port values into `.out` and unpack provide/require-port values via `VirtualMachine`.
  * Apply incoming `.in` slice writes and return affected require port IDs.
  * Apply incoming `.cout` / `.cin` writes (2-byte LE `u16` per port), computing `(port_id, new_count)` diffs and supporting reset-to-zero on disconnect.
* [x] **NodeInstance & PortInstance (`src/runtime/node_instance.rs`)**:
  * Compile all provide and require ports on attachment, calculate offsets via `BytePortMap`, generate canonical `APX/1.3` `.apx` bytes via `Writer`, and populate initial `.out`/`.in` values.
  * Register local `.apx` and `.out` files with `FileManager`, send initial snapshots when opened by the server, and automatically open remote `<Node>.in`, `<Node>.cout`, and `<Node>.cin` files when published by the server.
* [x] **NodeManager (`src/runtime/node_manager.rs`)**:
  * Manage one or more attached `NodeInstance`s, enforce unique node names, and route server-published remote files to the matching node by `<NodeName>.<ext>` stem.

---

# Phase 6 — Transport Layer & High-Level `Client` API (`v0.1.0`) (Completed)

Deliver the complete, ergonomic, thread-safe Rust APX client with TCP/UNIX transports and live `apx-server` interoperability.

* [x] **Transport Abstraction & In-Memory Test Transport (`src/transport/mod.rs`, `test_connection.rs`)**:
  * Define a minimal `Transport` / `Connection` trait (`send`, `close`, `is_connected`, event hooks or channel bridge).
  * Implement `TestConnection` (in-memory paired byte pipes) to test the full `Client <-> FileManager <-> NodeManager` pipeline deterministically without opening real sockets.
* [x] **Pure-`std` Socket Transports (`src/transport/socket.rs`)**:
  * Implement `ReconnectConfig` (`enabled`, `interval: Duration`, `max_delay: Option<Duration>`, `max_attempts: Option<u32>`).
  * Implement `TcpConnection` (`std::net::TcpStream` with `connect_timeout` and `TCP_NODELAY`) and `UnixConnection` (`#[cfg(unix)] std::os::unix::net::UnixStream`).
  * Use `try_clone()` reader + `mpsc`-backed writer threads with `Shutdown::Both` for clean, zero-dependency teardown and optional auto-reconnect loop.
* [x] **High-Level `Client` API (`src/client.rs`)**:
  * Lifecycle: `Client::new()`, `Client::builder()`, `attach_node(...)`, `create_node(apx_text)`, `connect_tcp(addr)`, `connect_unix(path)`, `connect(transport)`, `disconnect()`, `wait_connected(timeout)`, plus automatic disconnect in `impl Drop for Client`.
  * Data access: `write(port, impl Into<Value>) -> Result<()>`, `read(port) -> Result<Value>`, `read_as<T: TryFrom<Value>>(port) -> Result<T>` (supporting lookup by port name or integer `PortId`).
  * O(1) port-ID callbacks: `on_port(port, closure)`, `on_data(closure)`, `on_port_count(port, closure)`, `on_connected(closure)`, `on_disconnected(closure)`, `on_error(closure)` — always invoked **outside** internal mutex locks.
  * Port connectivity queries: `get_port_count(port)`, `is_port_connected(port)`, `wait_for_port(port, timeout)`.
* [x] **Examples & Live `apx-server` Integration Tests**:
  * Add `examples/simple_client.rs` (matching `py-apx/examples/simple_client.py` and `c-apx`'s `SimpleClient`).
  * Add integration tests under `tests/` verifying full client-to-client signal exchange (scalars, strings, byte blobs, dynamic arrays, nested records, `.cin`/`.cout` counts, reconnect recovery) against both an in-process mock server and `c-apx`'s `apx-server` binary over TCP and UNIX sockets.

---

# Phase 7 — Post-`v0.1.0` Backlog (Optional / Future)

Features intentionally deferred from `v0.1.0` to keep the initial release focused and strictly zero-dependency (matching the scope of `py-apx` `v0.5.0`):

* [x] **APX IDL v1.3 Spec Follow-Up (`true` / `false` Boolean Initializers)**:
  * Revisit `AttributeParser`, `Node::finalize`, and `Writer` to support `=true` / `=false` boolean initializers added to APX IDL v1.3.
* [x] **Monitor & Log Viewer Backbone (for Downstream Rust GUI Apps)**:
  * Enable separate graphical Rust viewer crates (e.g., `egui`, `iced`, `slint`) to use `apx` as their zero-dependency network/protocol backbone while keeping GUI dependencies completely outside `rs-apx`.
  * **`FileStream` Protocol Support**: Implement block-preserving stream files (`FileType = 5`), buffer/window negotiation (`RMF_CMD_STREAM_OPEN` / `RMF_CMD_STREAM_OPEN_RSP`), cumulative credit-based flow control (`RMF_CMD_STREAM_WINDOW_UPDATE`), and stream reset (`RMF_CMD_STREAM_ABORT`) per [RemoteFile v1.1](https://apx.readthedocs.io/en/latest/specifications/protocols/remotefile1_1.html).
  * **Log & Monitor Event Decoders**: Decode server monitoring/logging stream payloads (`apx.diag.v1.*`, `server.log`, and `.apxlog` v1.0 containers) into strongly-typed Rust event enums suitable for forwarding over `std::sync::mpsc` channels into a GUI render loop.
* [x] **Queued Ports (`Q[n]` / `QUEUED_DATA`)**:
  * Full runtime queue push/pop/clear/read support over `.out`/`.in` buffers matching `QUEUED_DATA` VM headers.
* [x] **Strongly-Typed User Struct Traits (`ToApxValue` / `FromApxValue`)**:
  * Zero-dependency traits (`ToApxValue`, `FromApxValue`, `RecordBuilder`, `RecordReader`, `RawBytes`) allowing users to map custom Rust `struct`s directly to/from `Value` and `Client::write_typed` / `Client::read_typed`.
* [ ] **Optional RemoteFile v1.1 Protocol Extensions** *(pure-Rust or opt-in Cargo features to keep default build zero-dep)*:
  * [x] SHA-256 digests (`DigestType = 2`, pure-Rust FIPS 180-4 in `src/sha256.rs` + `FileInfo::with_sha256`).
  * [ ] Zlib-compressed `.apx` definitions (`RMF_CMD_PUBLISH_COMPRESSED_FILE`).
  * [ ] ECDSA P-256 signed definitions (`RMF_CMD_PUBLISH_SIGNED_FILE`).
  * [ ] TLS transport support.
* [x] **CLI Utilities (`src/bin/`)**:
  * Lightweight APX inspection and transformation CLI tools (`apx-size`, `apx-transform`) inspired by `py-apx/util/`.

---

## Verification & Quality Gates

Every phase should pass the following built-in Cargo checks before moving to the next phase:

```bash
# 1. Formatting check
cargo fmt --check

# 2. Linting (treat warnings as errors)
cargo clippy --all-targets -- -D warnings

# 3. Unit & integration tests
cargo test

# 4. Documentation build check
RUSTDOCFLAGS="-D warnings" cargo doc --no-deps
```
