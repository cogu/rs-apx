//! RemoteFile v1.1 (`RMFP/1.1`) wire protocol and transport-agnostic virtual file manager.
//!
//! Conforms to [RemoteFile v1.1](https://apx.readthedocs.io/en/latest/specifications/protocols/remotefile1_1.html).

pub mod file;
pub mod file_manager;
pub mod file_map;
pub mod protocol;

pub use file::{ApxFileType, File, infer_apx_file_type};
pub use file_manager::{
    DEFAULT_MAX_CHUNK_SIZE, DEFAULT_MAX_RECEIVE_SIZE, FileManager, FileManagerEvent,
};
pub use file_map::FileMap;
pub use protocol::{
    AddressHeader, CMD_AREA_SIZE, CMD_AREA_START_ADDRESS, Command, DigestType, FileInfo, FileType,
    Greeting, INVALID_ADDRESS,
};
