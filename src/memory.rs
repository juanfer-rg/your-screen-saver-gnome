//! Process memory helpers: reading the resident set size and giving freed
//! heap memory back to the system after the screensaver closes.

/// `VmRSS` and `VmHWM` (peak) of this process in KiB, from `/proc/self/status`.
pub fn rss_kib() -> Option<(u64, u64)> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    parse_status(&status)
}

fn parse_status(status: &str) -> Option<(u64, u64)> {
    let field = |name: &str| {
        status
            .lines()
            .find_map(|line| line.strip_prefix(name))
            .and_then(|rest| rest.split_whitespace().next())
            .and_then(|value| value.parse().ok())
    };
    Some((field("VmRSS:")?, field("VmHWM:")?))
}

/// "RSS 123.4 MB (peak 456.7 MB)", for logs.
pub fn describe() -> String {
    match rss_kib() {
        Some((rss, hwm)) => format!(
            "RSS {:.1} MB (peak {:.1} MB)",
            rss as f64 / 1024.0,
            hwm as f64 / 1024.0
        ),
        None => "RSS unknown".into(),
    }
}

/// Size from which glibc serves an allocation with its own `mmap`.
const MMAP_THRESHOLD: i32 = 1024 * 1024;

/// Makes big allocations (decoded and resized photos: several MB each) use
/// their own memory mappings, which go back to the system as soon as they
/// are freed.
///
/// By default glibc raises this threshold dynamically up to 32 MB after the
/// first large `free`, so later photo buffers come from the arenas instead;
/// with several decoding threads the arenas fragment and the process kept
/// hundreds of MB after the screensaver closed (v0.1.0: ~580 MB). A fixed
/// threshold also turns the dynamic adjustment off. Call it once, early.
pub fn tune_allocator() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    // SAFETY: mallopt only changes glibc allocator parameters.
    unsafe {
        libc::mallopt(libc::M_MMAP_THRESHOLD, MMAP_THRESHOLD);
    }
}

/// Returns free heap memory to the operating system.
///
/// Decoding photos makes many large allocations from several threads; once
/// they are freed glibc keeps most of them in its per-thread arenas, so the
/// resident size of a long-running daemon stays near its peak unless the
/// arenas are trimmed explicitly.
pub fn trim() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    // SAFETY: malloc_trim only walks glibc's own arenas; it takes no pointers.
    unsafe {
        libc::malloc_trim(0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_proc_status() {
        let status = "Name:\tx\nVmHWM:\t  2048 kB\nVmRSS:\t  1024 kB\nThreads:\t3\n";
        assert_eq!(parse_status(status), Some((1024, 2048)));
        assert_eq!(parse_status("Name:\tx\n"), None);
    }

    #[test]
    fn reads_own_memory() {
        let (rss, hwm) = rss_kib().expect("/proc/self/status");
        assert!(rss > 0 && hwm >= rss);
        trim();
    }
}
