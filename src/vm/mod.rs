//! APX Virtual Machine v2.1 serialization engine, bytecode compiler, and execution runtime.
//!
//! Conforms to [APX VM v2.1](https://apx.readthedocs.io/en/latest/specifications/vm/vm2_1.html)
//! and [APX Data Serialization Rules](https://apx.readthedocs.io/en/latest/specifications/vm/serialization_rules.html).

pub mod compiler;
pub mod deserializer;
pub mod machine;
pub mod program;
pub mod serializer;

pub use compiler::Compiler;
pub use deserializer::{Deserializer, ReadBuffer};
pub use machine::VirtualMachine;
pub use program::{OpCode, Operation, ProgramDecoder, ProgramEncoder, ProgramHeader, ProgramType};
pub use serializer::{Serializer, WriteBuffer};
