# rs-apx Backlog

Remaining optional and future enhancements for `rs-apx`. Completed milestones are tracked in [CHANGELOG.md](CHANGELOG.md).

## Static Rust Node Generator

* [ ] **Static Node Runtime Trait & Code Generator (`apx-gen` / `build.rs`)**:
  * Generate plain, type-safe Rust modules from `.apx` files (structs for `T"..."` records, enums for `VT(...)` value tables, typed provide/require port accessors and callbacks, and direct packed little-endian `.out`/`.in` serialization bypassing `Compiler` and `VirtualMachine` at runtime).
  * Expose a lightweight `StaticNode` runtime trait that attaches directly to `FileManager` and `Client` transports.

## Optional RemoteFile v1.1 Protocol Extensions

*(Pure-Rust implementations or opt-in Cargo features so the default build stays dependency-free.)*

* [ ] **Zlib-compressed `.apx` definitions** (`RMF_CMD_PUBLISH_COMPRESSED_FILE`) per [RemoteFile v1.1](https://apx.readthedocs.io/en/latest/specifications/protocols/remotefile1_1.html).
* [ ] **ECDSA P-256 signed definitions** (`RMF_CMD_PUBLISH_SIGNED_FILE`) per [RemoteFile v1.1](https://apx.readthedocs.io/en/latest/specifications/protocols/remotefile1_1.html).
* [ ] **TLS transport support** for encrypted TCP connections (including mutual TLS client certificates for monitor connections).

## Optional Offline Tooling & IDL Migration

* [ ] **APX/1.2 Upgrade Helper (`src/parser/upgrade.rs`)**:
  * Detect legacy `APX/1.2` files and report or auto-upgrade compatible definitions to [APX IDL v1.3](https://apx.readthedocs.io/en/latest/specifications/idl/apx_idl_13.html).
* [ ] **Additional `apx-transform` Actions**:
  * Add `join`, `split`, and `upgrade` actions to `apx-transform` for full offline parity with `py-apx`.

## Verification & Quality Gates

```bash
# Formatting check
cargo fmt --check

# Linting (treat warnings as errors)
cargo clippy --all-targets -- -D warnings

# Unit, integration, and doc tests
cargo test

# Documentation build check
RUSTDOCFLAGS="-D warnings" cargo doc --no-deps
```
