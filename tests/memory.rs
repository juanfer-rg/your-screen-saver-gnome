//! Regression test for the v0.1.0 memory leak: photo-sized buffers decoded
//! on several threads must go back to the system once freed, otherwise the
//! daemon keeps hundreds of MB after the screensaver closes.
//!
//! Its own test binary (own process), so other tests do not disturb RSS.

use yourscreensaver::memory;

const BUFFER: usize = 8 * 1024 * 1024; // ≈ a 1920×1080 RGBA photo
const PER_THREAD: usize = 12;
const THREADS: usize = 3;

fn rss_mb() -> f64 {
    memory::rss_kib().expect("/proc/self/status").0 as f64 / 1024.0
}

#[test]
fn freed_photo_buffers_return_to_the_system() {
    memory::tune_allocator();
    let before = rss_mb();
    for _round in 0..3 {
        let handles: Vec<_> = (0..THREADS)
            .map(|t| {
                std::thread::spawn(move || {
                    // Interleave sizes like decode + resize do, and keep a
                    // few small allocations alive in between.
                    let mut keep = Vec::new();
                    let mut buffers = Vec::new();
                    for i in 0..PER_THREAD {
                        let mut buffer = vec![0u8; BUFFER + i * 4096 + t];
                        buffer.iter_mut().step_by(4096).for_each(|b| *b = 1);
                        buffers.push(buffer);
                        keep.push(vec![1u8; 512]);
                    }
                    std::hint::black_box(&buffers);
                    drop(buffers);
                    keep
                })
            })
            .collect();
        let kept: Vec<_> = handles.into_iter().map(|h| h.join().unwrap()).collect();
        std::hint::black_box(kept);
    }
    memory::trim();
    let after = rss_mb();
    // ~288 MB were allocated per round; allow some slack for the allocator.
    assert!(
        after - before < 48.0,
        "RSS grew from {before:.1} MB to {after:.1} MB after freeing the buffers"
    );
}
