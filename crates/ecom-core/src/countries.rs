//! ISO 3166-1 alpha-2 country code → English display name.
//!
//! The checkout stores the country as its alpha-2 code (`"GB"`); invoices and
//! legal documents must render the human-readable name (`"United Kingdom"`).
//! Kept in `ecom-core` so both the HTTP layer (seller address) and the invoice
//! PDF generator (buyer address) share one source of truth.
//!
//! Unknown codes fall back to the uppercased code itself, so a future country
//! added to the frontend catalogue never renders as an empty line.

/// Resolve an ISO 3166-1 alpha-2 country code to its English name.
///
/// Case-insensitive. Returns the input uppercased when the code is unknown.
#[must_use]
pub fn country_name(code: &str) -> String {
    let code = code.trim().to_uppercase();
    let name: &str = match code.as_str() {
        "GB" => "United Kingdom",
        "US" => "United States",
        "CA" => "Canada",
        "AU" => "Australia",
        "NZ" => "New Zealand",
        // Europe
        "DE" => "Germany",
        "FR" => "France",
        "ES" => "Spain",
        "IT" => "Italy",
        "NL" => "Netherlands",
        "BE" => "Belgium",
        "AT" => "Austria",
        "PT" => "Portugal",
        "IE" => "Ireland",
        "SE" => "Sweden",
        "NO" => "Norway",
        "DK" => "Denmark",
        "FI" => "Finland",
        "PL" => "Poland",
        "CZ" => "Czech Republic",
        "SK" => "Slovakia",
        "HU" => "Hungary",
        "RO" => "Romania",
        "BG" => "Bulgaria",
        "HR" => "Croatia",
        "SI" => "Slovenia",
        "EE" => "Estonia",
        "LV" => "Latvia",
        "LT" => "Lithuania",
        "CY" => "Cyprus",
        "MT" => "Malta",
        "LU" => "Luxembourg",
        "GR" => "Greece",
        "CH" => "Switzerland",
        "LI" => "Liechtenstein",
        "IS" => "Iceland",
        "AD" => "Andorra",
        "MC" => "Monaco",
        "SM" => "San Marino",
        // Rest of world (common non-EU destinations)
        "IL" => "Israel",
        "TR" => "Turkey",
        "ZA" => "South Africa",
        "AE" => "United Arab Emirates",
        "SA" => "Saudi Arabia",
        "QA" => "Qatar",
        "KW" => "Kuwait",
        "BH" => "Bahrain",
        "OM" => "Oman",
        "IN" => "India",
        "CN" => "China",
        "KR" => "South Korea",
        "SG" => "Singapore",
        "MY" => "Malaysia",
        "TH" => "Thailand",
        "PH" => "Philippines",
        "ID" => "Indonesia",
        "VN" => "Vietnam",
        "BR" => "Brazil",
        "MX" => "Mexico",
        "AR" => "Argentina",
        "CL" => "Chile",
        "CO" => "Colombia",
        "PE" => "Peru",
        "JP" => "Japan",
        "RU" => "Russia",
        "UA" => "Ukraine",
        "PK" => "Pakistan",
        "BD" => "Bangladesh",
        "LK" => "Sri Lanka",
        "NG" => "Nigeria",
        "KE" => "Kenya",
        "EG" => "Egypt",
        "MA" => "Morocco",
        "TN" => "Tunisia",
        "DZ" => "Algeria",
        "GH" => "Ghana",
        "TZ" => "Tanzania",
        "UG" => "Uganda",
        "SN" => "Senegal",
        "CM" => "Cameroon",
        "CI" => "Côte d'Ivoire",
        "MU" => "Mauritius",
        "GI" => "Gibraltar",
        "FO" => "Faroe Islands",
        "GL" => "Greenland",
        "VA" => "Vatican City",
        other => other,
    };
    name.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_common_codes() {
        assert_eq!(country_name("GB"), "United Kingdom");
        assert_eq!(country_name("gb"), "United Kingdom");
        assert_eq!(country_name("US"), "United States");
        assert_eq!(country_name("DE"), "Germany");
        assert_eq!(country_name("SE"), "Sweden");
    }

    #[test]
    fn unknown_code_falls_back_to_uppercase_code() {
        assert_eq!(country_name("zz"), "ZZ");
    }
}
