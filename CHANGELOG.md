# Changelog

All notable changes to `rs-apx` will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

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
