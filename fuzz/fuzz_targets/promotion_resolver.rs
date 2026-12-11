#![no_main]
//! The resolver must never panic or overflow for any subtotal/instant on
//! a real ladder config.
use libfuzzer_sys::fuzz_target;
use rust_decimal::Decimal;

const LADDER: &str = r#"
[brand]
name = "Fuzz"
domain = "fuzz.example"

[promotions.standing]
enabled = true
label = "Member savings"

[[promotions.standing.tiers]]
min_subtotal_pence = 15000
discount_percent = 10
label = "Bronze"

[[promotions.standing.tiers]]
min_subtotal_pence = 30000
discount_percent = 15
free_shipping = true
label = "Silver"

[[promotions.standing.tiers]]
min_subtotal_pence = 60000
discount_percent = 20
credit_back_percent = 5
label = "Gold"
"#;

fuzz_target!(|data: (i64, i64)| {
    let (sub, seed) = data;
    let cfg: ecom_core::brand_config::BrandConfig = toml::from_str(LADDER).expect("fixture");
    let now = chrono::Utc::now() + chrono::Duration::seconds(seed % 31_536_000);
    let subtotal = Decimal::new(sub, 2);
    let _ = ecom_core::promotions::resolve_active_promotion(&cfg, subtotal, now);
    let _ = ecom_core::promotions::ladder_next_tier(&cfg, subtotal, now);
});
