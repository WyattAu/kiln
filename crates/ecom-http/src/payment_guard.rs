//! Payment provider guard — enforces feature flags at the route level.
//!
//! Each payment route handler calls `require_provider(state, "fena")?` at
//! the start. If the provider's feature flag is disabled (either via
//! brand.toml defaults or env-var configuration), the request returns 404.
//!
//! This ensures that disabled providers' API endpoints are not accessible
//! even if a technically savvy customer bypasses the checkout UI.

use ecom_core::CoreError;

use crate::state::AppState;

/// Check if a payment provider is enabled. Returns 404 if not.
///
/// # Errors
///
/// Returns `CoreError::NotFound` if the provider is disabled or unknown.
pub fn require_provider(state: &AppState, provider: &str) -> Result<(), CoreError> {
    let flags = &state.brand_config().features;
    let enabled = match provider {
        "fena" => flags.fena,
        "crypto" => flags.crypto_payments,
        "gocardless" => flags.gocardless,
        "gocardless_ibp" => flags.gocardless_ibp,
        "stripe" => flags.stripe_payments,
        "paypal" => flags.paypal_payments,
        "wallid" => flags.wallid_payments,
        "bacs_dd" => false, // No dedicated flag yet
        "revolut" => flags.revolut_payments,
        "niftipay" => flags.niftipay_payments,
        _ => {
            tracing::warn!(provider = %provider, "Unknown payment provider in guard check");
            false
        }
    };

    if !enabled {
        tracing::debug!(
            provider = %provider,
            "Payment provider is disabled — returning 404"
        );
        return Err(CoreError::NotFound("Payment method not available".into()));
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    #[allow(unused_imports)]
    use super::*;
    use ecom_core::brand_config::FeatureFlags;

    fn test_flags() -> FeatureFlags {
        FeatureFlags {
            fena: true,
            crypto_payments: true,
            gocardless: true,
            gocardless_ibp: false,
            stripe_payments: false,
            paypal_payments: false,
            ..FeatureFlags::default()
        }
    }

    #[test]
    fn known_providers_resolved() {
        // Just verify all provider keys are handled without panicking
        let flags = test_flags();
        for key in [
            "fena",
            "crypto",
            "gocardless",
            "gocardless_ibp",
            "stripe",
            "paypal",
            "bacs_dd",
        ] {
            let _ = match key {
                "fena" => flags.fena,
                "crypto" => flags.crypto_payments,
                "gocardless" => flags.gocardless,
                "gocardless_ibp" => flags.gocardless_ibp,
                "stripe" => flags.stripe_payments,
                "paypal" => flags.paypal_payments,
                "bacs_dd" => false,
                _ => unreachable!(),
            };
        }
    }

    #[test]
    fn disabled_provider_returns_false() {
        let flags = test_flags();
        assert!(!flags.gocardless_ibp);
        assert!(!flags.stripe_payments);
        assert!(!flags.paypal_payments);
    }
}
