#![no_main]
//! brand.toml parsing must never panic on arbitrary input.
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if let Ok(s) = std::str::from_utf8(data) {
        let _ = toml::from_str::<ecom_core::brand_config::BrandConfig>(s);
    }
});
