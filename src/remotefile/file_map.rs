//! RemoteFile virtual memory map and region-aligned address allocator ([`FileMap`]).

use std::collections::{BTreeMap, HashMap};

use crate::error::{ApxError, ErrorCode, Result};
use crate::remotefile::file::{ApxFileType, File, infer_apx_file_type};
use crate::remotefile::protocol::{
    CMD_AREA_START_ADDRESS, FileInfo, INVALID_ADDRESS, PORT_COUNT_AREA_START_ADDRESS,
};

// Default allocation regions & alignments (matching c-apx and py-apx)
const PORT_DATA_ADDRESS_START: u32 = 0x0000_0000;
const PORT_DATA_ADDRESS_ALIGNMENT: u32 = 0x0000_0400; // 1 KB

const DEFINITION_ADDRESS_START: u32 = 0x0400_0000; // 64 MB
const DEFINITION_ADDRESS_ALIGNMENT: u32 = 0x0004_0000; // 256 KB

const PORT_COUNT_ADDRESS_START: u32 = PORT_COUNT_AREA_START_ADDRESS; // 128 MB
const PORT_COUNT_ADDRESS_ALIGNMENT: u32 = 0x0000_0400; // 1 KB

const USER_DEFINED_ADDRESS_START: u32 = 0x2000_0000; // 512 MB
const USER_DEFINED_ADDRESS_ALIGNMENT: u32 = 0x0000_1000; // 4 KB

const fn region_config(file_type: ApxFileType) -> (u32, u32, u32) {
    match file_type {
        ApxFileType::ProvidePortData | ApxFileType::RequirePortData => (
            PORT_DATA_ADDRESS_START,
            DEFINITION_ADDRESS_START,
            PORT_DATA_ADDRESS_ALIGNMENT,
        ),
        ApxFileType::Definition => (
            DEFINITION_ADDRESS_START,
            PORT_COUNT_ADDRESS_START,
            DEFINITION_ADDRESS_ALIGNMENT,
        ),
        ApxFileType::ProvidePortCount | ApxFileType::RequirePortCount => (
            PORT_COUNT_ADDRESS_START,
            USER_DEFINED_ADDRESS_START,
            PORT_COUNT_ADDRESS_ALIGNMENT,
        ),
        ApxFileType::Unknown => (
            USER_DEFINED_ADDRESS_START,
            CMD_AREA_START_ADDRESS,
            USER_DEFINED_ADDRESS_ALIGNMENT,
        ),
    }
}

const fn align_up(address: u32, alignment: u32) -> Option<u32> {
    match address.checked_add(alignment - 1) {
        Some(v) => Some(v & !(alignment - 1)),
        None => None,
    }
}

/// Maintains a non-overlapping, address-sorted set of local or remote virtual files.
#[derive(Debug, Clone)]
pub struct FileMap {
    is_remote: bool,
    by_address: BTreeMap<u32, File>,
    name_to_address: HashMap<String, u32>,
}

impl FileMap {
    /// Creates an empty [`FileMap`].
    pub fn new(is_remote: bool) -> Self {
        Self {
            is_remote,
            by_address: BTreeMap::new(),
            name_to_address: HashMap::new(),
        }
    }

    /// Returns `true` if this map holds remote peer files.
    pub const fn is_remote(&self) -> bool {
        self.is_remote
    }

    /// Returns the number of mapped files.
    pub fn len(&self) -> usize {
        self.by_address.len()
    }

    /// Returns `true` if no files are mapped.
    pub fn is_empty(&self) -> bool {
        self.by_address.is_empty()
    }

    /// Iterates over mapped files in ascending start-address order.
    pub fn iter(&self) -> impl Iterator<Item = &File> {
        self.by_address.values()
    }

    /// Iterates mutably over mapped files in ascending start-address order.
    pub fn iter_mut(&mut self) -> impl Iterator<Item = &mut File> {
        self.by_address.values_mut()
    }

    /// Registers a file, auto-assigning a region-aligned address if `address == INVALID_ADDRESS`.
    pub fn add(&mut self, mut file_info: FileInfo) -> Result<&File> {
        file_info.validate()?;
        if self.name_to_address.contains_key(&file_info.name) {
            return Err(ApxError::protocol(
                ErrorCode::FileAlreadyExists,
                format!("file '{}' already exists in FileMap", file_info.name),
            ));
        }

        if file_info.address == INVALID_ADDRESS {
            file_info.address = self.auto_assign_address(&file_info.name, file_info.size)?;
        }
        self.check_no_overlap(file_info.address, file_info.size)?;

        let address = file_info.address;
        let name = file_info.name.clone();
        self.by_address
            .insert(address, File::new(file_info, self.is_remote));
        self.name_to_address.insert(name, address);
        Ok(self.by_address.get(&address).expect("just inserted"))
    }

    /// Removes the file starting at exact `address`, returning it if present.
    pub fn remove(&mut self, address: u32) -> Option<File> {
        let removed = self.by_address.remove(&address)?;
        self.name_to_address.remove(removed.name());
        Some(removed)
    }

    /// Finds the file whose `[start, end)` range contains `address`.
    pub fn find_by_address(&self, address: u32) -> Option<&File> {
        let (&start, candidate) = self.by_address.range(..=address).next_back()?;
        if candidate.size() == 0 {
            if address == start {
                Some(candidate)
            } else {
                None
            }
        } else if address < candidate.end_address() {
            Some(candidate)
        } else {
            None
        }
    }

    /// Finds a file by its exact start address.
    pub fn find_by_start_address(&self, address: u32) -> Option<&File> {
        self.by_address.get(&address)
    }

    /// Finds a mutable file reference by its exact start address.
    pub fn find_by_start_address_mut(&mut self, address: u32) -> Option<&mut File> {
        self.by_address.get_mut(&address)
    }

    /// Finds a file by exact name.
    pub fn find_by_name(&self, name: &str) -> Option<&File> {
        let &addr = self.name_to_address.get(name)?;
        self.by_address.get(&addr)
    }

    /// Removes all files from this map, returning them in address order.
    pub fn clear(&mut self) -> Vec<File> {
        self.name_to_address.clear();
        std::mem::take(&mut self.by_address).into_values().collect()
    }

    fn auto_assign_address(&self, name: &str, size: u32) -> Result<u32> {
        let apx_type = infer_apx_file_type(name);
        let (region_start, region_end, alignment) = region_config(apx_type);
        let mut candidate = region_start;

        for (_, existing) in self.by_address.range(region_start..region_end) {
            if existing.end_address() > candidate {
                candidate = align_up(existing.end_address(), alignment)
                    .ok_or(ApxError::Code(ErrorCode::FileTooLarge))?;
            }
        }

        let end = candidate
            .checked_add(size)
            .ok_or(ApxError::Code(ErrorCode::FileTooLarge))?;
        if end > region_end || end > CMD_AREA_START_ADDRESS {
            return Err(ApxError::protocol(
                ErrorCode::FileTooLarge,
                format!("no space left in region for '{name}' (size={size})"),
            ));
        }
        Ok(candidate)
    }

    fn check_no_overlap(&self, address: u32, size: u32) -> Result<()> {
        let end_address = address
            .checked_add(size)
            .ok_or(ApxError::Code(ErrorCode::InvalidAddress))?;
        if address >= CMD_AREA_START_ADDRESS || end_address > CMD_AREA_START_ADDRESS {
            return Err(ApxError::protocol(
                ErrorCode::InvalidAddress,
                format!("address range [0x{address:X}, 0x{end_address:X}) out of bounds"),
            ));
        }

        if let Some((&prev_addr, prev)) = self.by_address.range(..=address).next_back()
            && (prev_addr == address || prev.end_address() > address)
        {
            return Err(ApxError::protocol(
                ErrorCode::FileAlreadyExists,
                format!(
                    "address range [0x{address:X}, 0x{end_address:X}) overlaps '{}'",
                    prev.name()
                ),
            ));
        }

        if let Some((&next_addr, next)) = self.by_address.range(address..).next()
            && end_address > next_addr
        {
            return Err(ApxError::protocol(
                ErrorCode::FileAlreadyExists,
                format!(
                    "address range [0x{address:X}, 0x{end_address:X}) overlaps '{}'",
                    next.name()
                ),
            ));
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_assigns_region_aligned_addresses_and_finds_by_offset() {
        let mut map = FileMap::new(false);

        let out1 = map
            .add(FileInfo::new("NodeA.out", 16).unwrap())
            .unwrap()
            .address();
        let out2 = map
            .add(FileInfo::new("NodeB.out", 32).unwrap())
            .unwrap()
            .address();
        let apx1 = map
            .add(FileInfo::new("NodeA.apx", 200).unwrap())
            .unwrap()
            .address();
        let cin1 = map
            .add(FileInfo::new("NodeA.cin", 4).unwrap())
            .unwrap()
            .address();

        assert_eq!(out1, 0x0000_0000);
        assert_eq!(out2, 0x0000_0400);
        assert_eq!(apx1, 0x0400_0000);
        assert_eq!(cin1, 0x0800_0000);

        assert_eq!(
            map.find_by_address(0x0000_0008).unwrap().name(),
            "NodeA.out"
        );
        assert!(map.find_by_address(0x0000_0010).is_none());
        assert_eq!(
            map.find_by_name("NodeA.apx").unwrap().address(),
            0x0400_0000
        );
    }

    #[test]
    fn rejects_overlapping_and_duplicate_files() {
        let mut map = FileMap::new(true);
        let f1 = FileInfo::new("A.in", 64)
            .unwrap()
            .with_address(0x100)
            .unwrap();
        map.add(f1).unwrap();

        // Overlapping range
        let f2 = FileInfo::new("B.in", 16)
            .unwrap()
            .with_address(0x120)
            .unwrap();
        assert_eq!(
            map.add(f2).unwrap_err().error_code(),
            Some(ErrorCode::FileAlreadyExists)
        );

        // Duplicate name
        let f3 = FileInfo::new("A.in", 16)
            .unwrap()
            .with_address(0x200)
            .unwrap();
        assert_eq!(
            map.add(f3).unwrap_err().error_code(),
            Some(ErrorCode::FileAlreadyExists)
        );
    }
}
