// SPDX-License-Identifier: GPL-3.0-only
//! Any bytes as a manifest: parsing and checking it for either game must never panic.
#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if let Ok(manifest) = serde_json::from_slice::<bfepack::Manifest>(data) {
        for game in bfepack::Game::ALL {
            let _ = bfepack::validate_manifest(&manifest, game);
        }
        let _ = manifest.maps();
    }
    if let Ok(text) = std::str::from_utf8(data) {
        let _ = bfepack::safe_path(text, true);
        let _ = bfepack::safe_path_for(text, true, bfepack::Game::Swbf2);
    }
});
