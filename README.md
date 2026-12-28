# rs-apx

A Rust client implementation of [APX](https://apx.readthedocs.io/en/latest/) (AUTOSAR Port eXchange), a lightweight, low-latency streaming IPC and network middleware for automotive signals and embedded systems.

## Highlights

* **Safe Rust with no third-party dependencies**: Built exclusively on Rust and `std` with `#![forbid(unsafe_code)]`.
* **Normative APX compliance**:
  * [APX IDL v1.3](https://apx.readthedocs.io/en/latest/specifications/idl/apx_idl_13.html) parser (`NodeParser`, `SignatureParser`, `AttributeParser`, `NodeBuilder`) and canonical `Writer`.
  * [APX VM v2.1](https://apx.readthedocs.io/en/latest/specifications/vm/vm2_1.html) bytecode compiler, virtual machine, and [Data Serialization Rules](https://apx.readthedocs.io/en/latest/specifications/vm/serialization_rules.html) (scalars, strings, byte blobs, dynamic arrays, nested records, queued ports).
  * [NumHeader](https://apx.readthedocs.io/en/latest/specifications/protocols/numheader.html) (`NumHeader16` / `NumHeader32`) framing.
  * [RemoteFile v1.1](https://apx.readthedocs.io/en/latest/specifications/protocols/remotefile1_1.html) (`RMFP/1.1`) Sans-I/O `FileManager`, `FileStream` credit-based flow control, and FIPS 180-4 SHA-256 digests.
* **Thread-safe `Client` API**: TCP and UNIX domain socket transports with auto-reconnect, deadlock-free O(1) port callbacks, queued port operations, and `ToApxValue` / `FromApxValue` traits for custom structs.
* **Monitor & event log codecs (`apx::monitor`)**: Wire codecs for `apx.diag.v1.*` diagnostics, `server.log` structured event streams, and `.apxlog` v1.0 capture containers.
* **Clean library crate (`apx`)**: The repository and Cargo package are named `rs-apx`, while Rust code imports the library as `use apx::...;`.

## Quick Example

```rust
use std::time::Duration;
use apx::{Client, Value};

const NODE_DEF: &str = r#"APX/1.3
N"SimpleClient"
P"IsVehicleMoving"b:=false
R"VehicleSpeed"S:=0
"#;

fn main() -> apx::Result<()> {
    let client = Client::new();
    client.create_node(NODE_DEF)?;

    let writer = client.handle();
    client.on_port("VehicleSpeed", move |val: &Value| {
        if let Some(speed) = val.as_u16() {
            let _ = writer.write("IsVehicleMoving", speed > 0);
        }
    })?;

    client.connect_tcp("127.0.0.1", 5000)?;
    client.wait_connected(Duration::from_secs(5));
    Ok(())
}
```

Run the self-contained in-memory example with:

```bash
cargo run --example simple_client
```

## CLI Utilities

* `apx-size` — compute serialized virtual-file sizes (`.apx`, `.in`, `.out`, `.cin`, `.cout`) in text or `--json` format:
  ```bash
  cargo run --bin apx-size -- path/to/node.apx
  ```
* `apx-transform` — offline APX IDL v1.3 transformations (`normalize`, `compact`, `mirror`):
  ```bash
  cargo run --bin apx-transform -- normalize path/to/node.apx -o normalized.apx
  cargo run --bin apx-transform -- compact path/to/node.apx -o compact.apx
  cargo run --bin apx-transform -- mirror path/to/node.apx -o mirrored.apx
  ```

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

Remaining optional future work is tracked in [BACKLOG.md](BACKLOG.md).

## License

This project is licensed under the MIT License — see [LICENSE](LICENSE) for details.
