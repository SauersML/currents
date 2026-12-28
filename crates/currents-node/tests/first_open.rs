//! The first stores of a process, opened at the same moment by several threads. In a process of its own each time, as only the
//! very first opening sets the library up.

use currents_node::store::Store;
use std::sync::{Arc, Barrier};

const DIR: &str = "FIRST_OPEN_DIR";

#[test]
fn stores_opened_at_once_in_a_new_process_all_open() {
    if let Ok(dir) = std::env::var(DIR) {
        let start = Arc::new(Barrier::new(16));
        let all: Vec<_> = (0..16).map(|i| {
            let (start, path) = (start.clone(), std::path::Path::new(&dir).join(format!("{i}.sqlite")));
            std::thread::spawn(move || {
                start.wait();
                Store::open(&path).map(drop).map_err(|e| format!("{e:#}"))
            })
        }).collect();
        for t in all { assert_eq!(t.join().unwrap(), Ok(())); }
        return;
    }
    let dir = std::env::temp_dir().join(format!("first-open-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    // The first process makes the stores. The others find them, so their threads come to the library at nearly the same moment.
    for i in 0..200 {
        let out = std::process::Command::new(std::env::current_exe().unwrap()).env(DIR, &dir).output().unwrap();
        assert!(out.status.success(), "process {i}: {}", String::from_utf8_lossy(&out.stdout));
    }
    std::fs::remove_dir_all(&dir).unwrap();
}
