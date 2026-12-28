//! Byte-offset to port-ID lookup map ([`BytePortMap`]) for packed `.out`/`.in` buffers.

/// Maps packed byte offsets and byte ranges in `.out`/`.in` buffers to integer port IDs
/// using `O(log n)` binary search.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BytePortMap {
    offsets: Vec<usize>,
    sizes: Vec<usize>,
    total_size: usize,
}

impl BytePortMap {
    /// Builds a [`BytePortMap`] from ordered port byte sizes.
    pub fn new(port_sizes: &[usize]) -> Self {
        let mut offsets = Vec::with_capacity(port_sizes.len());
        let mut sizes = Vec::with_capacity(port_sizes.len());
        let mut offset = 0usize;
        for &size in port_sizes {
            offsets.push(offset);
            sizes.push(size);
            offset += size;
        }
        Self {
            offsets,
            sizes,
            total_size: offset,
        }
    }

    /// Returns the total packed buffer size in bytes.
    pub const fn total_size(&self) -> usize {
        self.total_size
    }

    /// Returns the number of ports indexed by this map.
    pub fn num_ports(&self) -> usize {
        self.sizes.len()
    }

    /// Returns the starting byte offset of `port_id`.
    pub fn offset_of(&self, port_id: usize) -> Option<usize> {
        self.offsets.get(port_id).copied()
    }

    /// Returns the encoded byte size of `port_id`.
    pub fn size_of(&self, port_id: usize) -> Option<usize> {
        self.sizes.get(port_id).copied()
    }

    /// Returns the port ID owning byte `offset`, or `None` if out of range.
    pub fn lookup(&self, offset: usize) -> Option<usize> {
        if offset >= self.total_size || self.offsets.is_empty() {
            return None;
        }
        let idx = self
            .offsets
            .partition_point(|&o| o <= offset)
            .checked_sub(1)?;
        if offset < self.offsets[idx] + self.sizes[idx] {
            Some(idx)
        } else {
            None
        }
    }

    /// Returns ordered port IDs whose byte ranges overlap `[offset, offset + size)`.
    pub fn lookup_range(&self, offset: usize, size: usize) -> Vec<usize> {
        if size == 0 || offset >= self.total_size || self.offsets.is_empty() {
            return Vec::new();
        }
        let end = offset.saturating_add(size).min(self.total_size);
        let mut idx = self
            .offsets
            .partition_point(|&o| o <= offset)
            .saturating_sub(1);

        let mut port_ids = Vec::new();
        while idx < self.offsets.len() && self.offsets[idx] < end {
            let port_end = self.offsets[idx] + self.sizes[idx];
            if port_end > offset {
                port_ids.push(idx);
            }
            idx += 1;
        }
        port_ids
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_single_offsets_and_overlapping_ranges() {
        // Port 0: [0, 2), Port 1: [2, 3), Port 2: [3, 7), Port 3: [7, 15)
        let map = BytePortMap::new(&[2, 1, 4, 8]);
        assert_eq!(map.total_size(), 15);
        assert_eq!(map.num_ports(), 4);
        assert_eq!(map.offset_of(2), Some(3));
        assert_eq!(map.size_of(2), Some(4));

        assert_eq!(map.lookup(0), Some(0));
        assert_eq!(map.lookup(1), Some(0));
        assert_eq!(map.lookup(2), Some(1));
        assert_eq!(map.lookup(3), Some(2));
        assert_eq!(map.lookup(6), Some(2));
        assert_eq!(map.lookup(14), Some(3));
        assert_eq!(map.lookup(15), None);

        assert_eq!(map.lookup_range(0, 15), vec![0, 1, 2, 3]);
        assert_eq!(map.lookup_range(1, 3), vec![0, 1, 2]);
        assert_eq!(map.lookup_range(3, 4), vec![2]);
        assert_eq!(map.lookup_range(5, 0), Vec::<usize>::new());
        assert_eq!(map.lookup_range(15, 2), Vec::<usize>::new());
    }
}
