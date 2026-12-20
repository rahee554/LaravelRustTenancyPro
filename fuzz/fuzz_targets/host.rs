#![no_main]

use laravel_rust_tenancy_pro::Domain;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    // Host headers are client input: any bytes must parse or fail cleanly, never panic.
    if let Ok(text) = std::str::from_utf8(data) {
        let _ = Domain::parse(text);
    }
});
