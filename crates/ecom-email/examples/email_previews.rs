//! Static email-preview export (dev tool).
//!
//! Renders every sendable email template with dummy data to a directory,
//! for environments where the API isn't running (the frontend `/preview/emails`
//! page falls back to these files). The live source of truth is the
//! flag-gated `GET /api/v1/dev/email-previews` endpoint — run this to refresh
//! the committed snapshot after template changes.
//!
//! ```sh
//! cargo run -p ecom-email --example email_previews -- [OUT_DIR] [BRAND_TOML]
//! ```
//!
//! - `OUT_DIR` defaults to `preview-emails/` (relative to CWD).
//! - `BRAND_TOML` is optional; when omitted, a dummy brand is used so the
//!   export works without the repo's `brand.toml`.

use std::fs;
use std::path::PathBuf;

use anyhow::Context;
use ecom_core::BrandConfig;
use ecom_email::preview;
use ecom_email::templates::EmailGlobals;

fn main() -> anyhow::Result<()> {
    let mut args = std::env::args().skip(1);
    let out_dir = PathBuf::from(args.next().unwrap_or_else(|| "preview-emails".into()));
    let brand_path = args.next();

    let brand = match brand_path {
        Some(path) => {
            let content = fs::read_to_string(&path)
                .with_context(|| format!("Failed to read brand.toml at {path}"))?;
            toml::from_str(&content).context("Failed to parse brand.toml as BrandConfig")?
        }
        None => dummy_brand(),
    };

    let base_url = format!("https://{}", brand.brand.domain);
    let globals =
        EmailGlobals::from_brand(&brand, base_url, brand.localization.default_locale.clone());

    let previews = preview::render_all(&globals)?;

    fs::create_dir_all(&out_dir)?;
    let mut index: Vec<serde_json::Value> = Vec::with_capacity(previews.len());
    for p in &previews {
        let file_name = format!("{}.html", p.template);
        fs::write(out_dir.join(&file_name), &p.html)?;
        index.push(serde_json::json!({
            "template": p.template,
            "label": p.label,
            "sender": p.sender,
            "subject_key": p.subject_key,
            "subject": p.subject,
            "html": p.html,
        }));
    }
    fs::write(
        out_dir.join("index.json"),
        serde_json::to_string_pretty(&index)?,
    )?;

    println!(
        "Exported {} email previews to {}",
        previews.len(),
        out_dir.display()
    );
    Ok(())
}

/// A minimal brand for standalone exports (no `brand.toml` on disk).
fn dummy_brand() -> BrandConfig {
    let mut brand = BrandConfig::default();
    brand.brand.name = "Kingston Peptides".into();
    brand.brand.domain = "kingstonpeptides.com".into();
    brand.brand.legal_name = "Kingston Trade Solutions Ltd".into();
    brand.localization.default_locale = "en".into();
    brand.email.accent_color = "#2563eb".into();
    // Deliberately excludes the company name — the footer legal line below
    // renders `legal_name` + company number + registered office, so including
    // the name here would duplicate it in every email.
    brand.email.footer_text = "For research use only.".into();
    brand.legal.company_number = "17291602".into();
    brand.legal.terms_url = "/terms".into();
    brand.legal.privacy_url = "/privacy".into();
    brand.legal.refund_url = "/returns".into();
    brand.legal.cookies_url = "/cookies".into();
    brand.contact.email = "support@kingstonpeptides.com".into();
    brand.contact.address.line1 = "7 Commerce Way".into();
    brand.contact.address.city = "London".into();
    brand.contact.address.postal_code = "EC2A 4AB".into();
    brand.contact.address.country = "United Kingdom".into();
    brand
}
