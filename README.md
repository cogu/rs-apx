# rs-apx

A zero-dependency Rust client implementation of [APX](https://apx.readthedocs.io/en/latest/) (AUTOSAR Port eXchange), a lightweight, low-latency streaming IPC and network middleware for automotive signals and embedded systems.

> **Status:** Early development. See [BACKLOG.md](BACKLOG.md) for the full architecture and phased implementation roadmap.

## Design Goals

* **Zero external dependencies**: Built exclusively on Rust and its standard library (`std`).
* **Safe Rust**: Enforces `#![forbid(unsafe_code)]`.
* **Normative APX compliance**:
  * [APX IDL v1.3](https://apx.readthedocs.io/en/latest/specifications/idl/apx_idl_13.html)
  * [APX VM v2.1](https://apx.readthedocs.io/en/latest/specifications/vm/vm2_1.html) & [Data Serialization Rules](https://apx.readthedocs.io/en/latest/specifications/vm/serialization_rules.html)
  * [NumHeader](https://apx.readthedocs.io/en/latest/specifications/protocols/numheader.html) (`NumHeader16` / `NumHeader32`)
  * [RemoteFile v1.1](https://apx.readthedocs.io/en/latest/specifications/protocols/remotefile1_1.html) (`RMFP/1.1`)
* **Clean library crate (`apx`)**: The repository and Cargo package are named `rs-apx`, while Rust code imports the library as `use apx::...;`.

## Development

```bash
# Run unit, integration, and doc tests
cargo test

# Lint and formatting checks
cargo fmt --check
cargo clippy --all-targets -- -D warnings

# Generate and open local API documentation
cargo doc --no-deps --open
```

## License

This project is licensed under the MIT License — see [LICENSE](LICENSE) for details.
