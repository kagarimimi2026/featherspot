#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

fn main() -> std::process::ExitCode {
    featherspot::main_entry()
}

#[cfg(all(test, windows, target_env = "msvc"))]
mod tests {
    /// The exe tells Windows to look for its libraries in System32 alone, not beside it: the
    /// load flags in its header (`build.rs`).
    #[test]
    fn libraries_beside_the_exe_are_not_looked_for() {
        let exe = std::fs::read(std::env::current_exe().unwrap()).unwrap();
        let u16_at = |at: usize| u16::from_le_bytes(exe[at..at + 2].try_into().unwrap());
        let u32_at = |at: usize| u32::from_le_bytes(exe[at..at + 4].try_into().unwrap()) as usize;
        let pe = u32_at(0x3c);
        let optional = pe + 24;
        assert_eq!(u16_at(optional), 0x20b, "a 64-bit exe");
        if cfg!(unoptimized_debug) {
            let reserve = u32_at(optional + 72);
            assert!(
                reserve >= 4 << 20,
                "shared windows need stack space in unoptimized debug builds"
            );
        }
        // The eleventh data directory is the load configuration, by its address in memory.
        let config = u32_at(optional + 112 + 10 * 8);
        let sections = optional + usize::from(u16_at(pe + 20));
        let at = (0..usize::from(u16_at(pe + 6)))
            .map(|n| sections + n * 40)
            .find_map(|s| {
                let from = u32_at(s + 12);
                (from..from + u32_at(s + 16))
                    .contains(&config)
                    .then(|| config - from + u32_at(s + 20))
            })
            .expect("a load configuration");
        // DependentLoadFlags: LOAD_LIBRARY_SEARCH_SYSTEM32.
        assert_eq!(u16_at(at + 78), 0x800);
    }
}
