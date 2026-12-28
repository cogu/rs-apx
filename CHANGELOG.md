# Changelog

All notable changes to `rs-apx` will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.1.0] 2026-12-28

### Added

* **Crate Foundation (`apx`)**:
  * Library crate layout (`[lib] name = "apx"`) with `#![forbid(unsafe_code)]`, MIT `LICENSE`, `README.md`, and phased `BACKLOG.md`.
  * Core APX enums (`PortType`, `SizeType`, `TypeCode`) with wire-size and classification helpers.
* **Error Types (`apx::error`)**:
  * Normative `ErrorCode` (`1..=87`) matching `c-apx` and RemoteFile v1.1 `RMF_CMD_NACK` wire error codes.
  * Structured `ApxError` enum and `apx::Result<T>` alias with `Display`, `std::error::Error`, `From<ErrorCode>`, and `From<std::io::Error>` implementations.
* **Variant Data Representation (`apx::value`)**:
  * Compact 32-byte `Value` enum (`None`, `Bool`, `Int(i64)`, `UInt(u64)`, `String`, `Bytes`, `Array`, `Record(BTreeMap<String, Value>)`) for APX VM v2.1 serialization and client APIs.
  * Cross-sign integer `PartialEq`/`Eq`, `Value::record`/`Value::array` constructors, `as_*` accessors, range-checked `to_*` converters, and `From`/`TryFrom` conversions.
* **Semantic IDL Model (`apx::model`)**:
  * APX IDL v1.3 model types (`Node`, `DataType`, `Port`, `DataElement`, `DataSignature`, `Limits`, `TypeRef`, `PortAttributes`, `TypeAttributes`, `Computation`, `ValueTable`, `RationalScaling`) and fluent `NodeBuilder`.
  * `Node::finalize()` resolving `T[index]` and `T["ScopedName"]` references with cycle detection, effective element expansion, typed initial value derivation (including Latin-1/UTF-8 string validation), and canonical sorting with resolved index remapping.
* **APX IDL v1.3 Parsers & Writer (`apx::parser`, `apx::writer`)**:
  * Hand-written `Cursor`-based lexical helpers (`Name`/`ScopedName` validation, quote-aware comment/colon splitting, RFC-8259 JSON string literals with UTF-16 surrogate pairs, decimal/hex integers, floats).
  * `SignatureParser`, `AttributeParser`, and `NodeParser` supporting the full APX IDL v1.3 grammar, including `true` / `false` boolean initializers with strict type validation.
  * Canonical `APX/1.3` text `Writer` supporting named (`T["..."]`) and compact (`T[index]`) output, `true`/`false` boolean formatting, JSON string escaping, and lossless round-tripping.
* **Binary Serializer & Deserializer (`apx::vm::serializer`, `apx::vm::deserializer`)**:
  * `WriteBuffer` and `ReadBuffer` with deterministic `padded_next` slot advancement for dynamic arrays and dynamic strings.
  * Stack-based `Serializer` (borrowing `&Value` without cloning) and `Deserializer` supporting all signed/unsigned little-endian integers, `BOOL`, `BYTE`, Latin-1 (`a`) and UTF-8 (`A`) fixed/dynamic strings, fixed/dynamic arrays, nested records, arrays of records (`array_next`), and signed/unsigned range limit checks.
* **APX VM v2.1 Compiler & Virtual Machine (`apx::vm::program`, `apx::vm::compiler`, `apx::vm::machine`)**:
  * `ProgramEncoder` and `ProgramDecoder` for VM v2.1 variable-length program headers (including queued port `DATA_SIZE` extensions), instruction codecs, and nested loop marks.
  * Bytecode `Compiler` compiling finalized `Port` and `DataElement` trees into `PACK` and `UNPACK` programs with pre-pack / post-unpack `LIMIT_CHECK_*` ordering.
  * Stateless `VirtualMachine` execution engine (`inspect_header`, `pack`, `unpack`) supporting full `RefProvider` type matrices, dynamic arrays of records (including empty dynamic record arrays), and range enforcement.
* **NumHeader Framing & RemoteFile v1.1 Protocol (`apx::numheader`, `apx::remotefile`)**:
  * `NumHeaderFormat`, `encode16`/`decode16` (including `32,768..=32,895` range extension), and `encode32`/`decode32` streaming frame codecs.
  * `RMFP/1.1` wire codecs (`Greeting` with `Message-Size` / `NumHeader-Format`, 2/4-byte `AddressHeader`, `FileInfo`, and all core control commands including `AcceptHeader`, `Nack`, `PublishFile`, `RevokeFile`, `OpenFile`, `CloseFile`, `Heartbeat`, and `Ping`).
  * `File`, region-aligned `BTreeMap`-backed `FileMap`, and Sans-I/O `FileManager` state machine with chunked fragmentation, `MORE_BIT` reassembly, normative Control/Data Area enforcement, and structured `FileManagerEvent` output.
* **Node Runtime (`apx::runtime`)**:
  * `O(log n)` `BytePortMap` for packed `.out`/`.in` byte-offset and range-to-port-ID lookup.
  * Thread-safe `NodeData` owning `.apx`, `.out`, `.in`, `.cout`, and `.cin` buffers with VM pack/unpack and `u16` LE connection-count diffing/reset.
  * `PortInstance`, `NodeInstance`, and `NodeManager` compiling ports, initializing buffers, publishing local files, auto-opening remote `.in`/`.cout`/`.cin` files, and producing structured `NodeEvent` updates.
* **Transports & High-Level `Client` (`apx::transport`, `apx::client`)**:
  * `Transport` trait, `ReconnectConfig`, deterministic in-memory `TestConnection`, and `std`-based `TcpConnection` / `UnixConnection` (`try_clone()` reader/writer threads with `Shutdown::Both` teardown and backoff auto-reconnect).
  * Thread-safe `Client` (disconnect-on-drop) and cloneable `ClientHandle` with `read`/`read_as`/`write`, `wait_connected`, `wait_for_port`, and deadlock-free O(1) port-ID callbacks (`on_port`, `on_port_count`, `on_data`, `on_connected`, `on_disconnected`, `on_error`).
  * Runnable `examples/simple_client.rs` and live `tests/apx_server_interop.rs` integration tests verified against `apx-server` over TCP and UNIX domain sockets (including reconnect recovery).
* **Typed Struct Mapping (`apx::value`, `apx::client`)**:
  * `ToApxValue`, `FromApxValue`, `RecordBuilder`, `RecordReader`, and `RawBytes` for mapping custom Rust `struct`s directly to/from APX values via `Client::write_typed` and `Client::read_typed`.
* **Queued Ports (`apx::runtime`, `apx::client`)**:
  * Runtime `Q[n]` (`QUEUED_DATA`) buffer operations (`push_queued`, `read_queued`, `pop_queued`, `clear_queue`) with `ErrorCode::QueueFull` bounds checking across `NodeData`, `NodeInstance`, `Client`, and `ClientHandle`.
* **RemoteFile `FileStream` & SHA-256 Digests (`apx::remotefile`, `apx::sha256`)**:
  * FIPS 180-4 SHA-256 implementation (`apx::sha256`) and `FileInfo::with_sha256` / `FileInfo::with_sha256_digest` (`DigestType = 2`).
  * `FileStream` protocol commands (`RMF_CMD_STREAM_OPEN`, `RMF_CMD_STREAM_OPEN_RSP`, `RMF_CMD_STREAM_WINDOW_UPDATE`, `RMF_CMD_STREAM_ABORT`) with block-preserving fragment reassembly and cumulative credit-based flow control in `FileManager`.
* **Server Monitor & Event Log Decoders (`apx::monitor`)**:
  * Wire codecs for `apx.diag.v1.*` diagnostic requests, responses, and port-value notifications.
  * Decoders for `server.log` structured event streams and `.apxlog` v1.0 capture container `ApxLogReader` / `ApxLogWriter`.
* **CLI Utilities (`src/bin/`)**:
  * `apx-size` for computing `.apx`, `.in`, `.out`, `.cin`, and `.cout` virtual-file byte sizes (text or `--json`).
  * `apx-transform` for offline APX IDL v1.3 transformations (`normalize`, `compact`, and `mirror`).
