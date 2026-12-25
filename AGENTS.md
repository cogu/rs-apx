# rs-apx project

rs-apx is the Rust implementation of APX (Autosar Port eXchange), a lightweight, low-latency streaming IPC and network middleware for automotive signals and embedded systems.

## Normative APX Specifications (`../apx`)

The official APX documentation and normative specification repository (`apx`) is checked out as a sibling directory at `../apx` relative to the `py-apx` workspace root:

Use the sibling checkout to read the specification source. When linking to APX from `py-apx` documentation, use the published [APX Documentation](https://apx.readthedocs.io/en/latest/) URLs instead of relative paths into `../apx`. For example, link to [RemoteFile v1.1 (Unreleased)](https://apx.readthedocs.io/en/latest/specifications/protocols/remotefile1_1.html), adding a section anchor when referring to a specific rule.


## Reference implementations

`c-apx` is the C reference implementation of APX and is checked out as a sibling repo at `../c-apx`.
It implements the soon to be released v0.4.0 version which has support for Remotefile v1.1 and APX IDL v1.3.

There's also a client implementation in done Python called py-apx. It's checked out at `../py-apx`.

