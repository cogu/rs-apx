//! RemoteFile virtual file descriptor and state ([`File`]).

use crate::remotefile::protocol::{DigestType, FileInfo, FileType};

/// APX-level virtual file role inferred from the file name suffix.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ApxFileType {
    Unknown,
    Definition,
    ProvidePortData,
    RequirePortData,
    ProvidePortCount,
    RequirePortCount,
}

/// Infers the [`ApxFileType`] role from a virtual filename's extension.
pub fn infer_apx_file_type(name: &str) -> ApxFileType {
    if name.ends_with(".apx") {
        ApxFileType::Definition
    } else if name.ends_with(".out") {
        ApxFileType::ProvidePortData
    } else if name.ends_with(".in") {
        ApxFileType::RequirePortData
    } else if name.ends_with(".cout") {
        ApxFileType::ProvidePortCount
    } else if name.ends_with(".cin") {
        ApxFileType::RequirePortCount
    } else {
        ApxFileType::Unknown
    }
}

/// Represents a local or remote virtual file mapped in a [`crate::remotefile::FileMap`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct File {
    file_info: FileInfo,
    is_remote: bool,
    is_open: bool,
    apx_file_type: ApxFileType,
}

impl File {
    /// Creates a closed [`File`] backed by `file_info`.
    pub fn new(file_info: FileInfo, is_remote: bool) -> Self {
        let apx_file_type = infer_apx_file_type(&file_info.name);
        Self {
            file_info,
            is_remote,
            is_open: false,
            apx_file_type,
        }
    }

    /// Returns the immutable [`FileInfo`] metadata.
    pub const fn file_info(&self) -> &FileInfo {
        &self.file_info
    }

    /// Returns the virtual file name.
    pub fn name(&self) -> &str {
        &self.file_info.name
    }

    /// Returns the start address in the virtual memory map.
    pub const fn address(&self) -> u32 {
        self.file_info.address
    }

    /// Returns the maximum size of the file in bytes.
    pub const fn size(&self) -> u32 {
        self.file_info.size
    }

    /// Returns the exclusive end address (`address + size`).
    pub const fn end_address(&self) -> u32 {
        self.file_info.address + self.file_info.size
    }

    /// Returns the RemoteFile wire [`FileType`].
    pub const fn file_type(&self) -> FileType {
        self.file_info.file_type
    }

    /// Returns the inferred [`ApxFileType`].
    pub const fn apx_file_type(&self) -> ApxFileType {
        self.apx_file_type
    }

    /// Returns the digest algorithm identifier.
    pub const fn digest_type(&self) -> DigestType {
        self.file_info.digest_type
    }

    /// Returns `true` if this file is owned by the remote peer.
    pub const fn is_remote(&self) -> bool {
        self.is_remote
    }

    /// Returns `true` if this file is currently open.
    pub const fn is_open(&self) -> bool {
        self.is_open
    }

    /// Marks the file open; returns `true` if the state changed from closed to open.
    pub fn open(&mut self) -> bool {
        if !self.is_open {
            self.is_open = true;
            true
        } else {
            false
        }
    }

    /// Marks the file closed; returns `true` if the state changed from open to closed.
    pub fn close(&mut self) -> bool {
        if self.is_open {
            self.is_open = false;
            true
        } else {
            false
        }
    }

    /// Returns `true` if `[address, address + size)` lies completely within this file.
    pub fn address_in_range(&self, address: u32, size: usize) -> bool {
        if address < self.address() {
            return false;
        }
        let Ok(size_u32) = u32::try_from(size) else {
            return false;
        };
        match address.checked_add(size_u32) {
            Some(end) => end <= self.end_address(),
            None => false,
        }
    }
}
