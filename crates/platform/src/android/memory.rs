//! Process memory helpers on Android.

pub fn private_bytes() -> u64 {
    0
}

pub fn private_resident() -> u64 {
    0
}

pub fn graphics(_chip: &str) -> Option<[u64; 2]> {
    None
}

pub fn graphics_drivers() -> Vec<String> {
    Vec::new()
}

pub fn tune_allocator() {}

pub fn compact_heaps() {}

#[cfg(feature = "perf")]
pub fn commit_charge() -> Option<(usize, usize)> {
    None
}

pub fn heap_summary() -> (usize, usize) {
    (0, 0)
}
