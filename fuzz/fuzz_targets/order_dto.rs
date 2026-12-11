#![no_main]
//! The order request DTO must never panic on arbitrary JSON.
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let _ = serde_json::from_slice::<ecom_http::routes::orders::CreateOrderRequest>(data);
});
