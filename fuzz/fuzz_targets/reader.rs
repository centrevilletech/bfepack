// SPDX-License-Identifier: GPL-3.0-only
//! Any bytes as a pack: opening, describing and verifying it must refuse or succeed, never panic,
//! hang or allocate without bound.
#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if let Ok(mut pack) = bfepack::Pack::read(std::io::Cursor::new(data)) {
        let _ = pack.info();
        let _ = pack.verify(&mut |_| Ok(()));
    }
});
