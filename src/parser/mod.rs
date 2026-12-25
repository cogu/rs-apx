//! APX IDL v1.3 parsers ([`NodeParser`], [`SignatureParser`], and [`AttributeParser`]).

pub mod attribute;
pub mod base;
pub mod node;
pub mod signature;

pub use attribute::AttributeParser;
pub use node::NodeParser;
pub use signature::SignatureParser;
