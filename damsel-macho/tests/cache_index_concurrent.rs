//! Several threads create one new shared-cache index at the same time.
//! Each open must wait for the others instead of failing on a busy file.

use std::sync::{Arc, Barrier};

#[test]
fn concurrent_first_opens_of_a_new_index_all_succeed() {
    const THREADS: usize = 16;
    const ROUNDS: usize = 30;
    for round in 0..ROUNDS {
        let dir = tempfile::tempdir().unwrap();
        // The index is created beside this path; the cache itself is not read.
        let cache_path = dir.path().join("dyld_shared_cache_arm64e");
        let barrier = Arc::new(Barrier::new(THREADS));
        let handles: Vec<_> = (0..THREADS)
            .map(|_| {
                let barrier = Arc::clone(&barrier);
                let cache_path = cache_path.clone();
                std::thread::spawn(move || {
                    barrier.wait();
                    damsel_macho::build_symbol_index(
                        &cache_path,
                        |_| Ok(vec![("_symbol".to_string(), 0x1000, "export".to_string())]),
                        1,
                    )
                    .map(|_| ())
                })
            })
            .collect();
        for handle in handles {
            let result = handle.join().unwrap();
            assert!(result.is_ok(), "round {round}: {result:?}");
        }
        assert!(damsel_macho::symbols_present(
            &damsel_macho::index_path_for(&cache_path)
        ));
    }
}
