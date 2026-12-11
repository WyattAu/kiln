//! Locale-aware money formatting for emails.
//!
//! Mirrors the frontend's `Intl.NumberFormat(locale, { style: 'currency',
//! currency })` output for the 11 supported locales and the 7 fiat display
//! currencies (`ecom_core::fx::FX_DISPLAY_CURRENCIES`), so emails render
//! amounts byte-for-byte like the storefront. The format tables below are
//! pinned by unit tests against real Node ICU output — update both sides in
//! tandem if any locale/currency convention changes.
//!
//! `format_money` returns a self-describing amount (symbol or ISO code
//! included), so templates do not need to append a currency code.

use rust_decimal::Decimal;

const NBSP: &str = "\u{00a0}";
const NNBSP: &str = "\u{202f}";
/// U+2212 MINUS SIGN — used by sv/no/fi instead of the ASCII hyphen.
const MINUS_SIGN: &str = "\u{2212}";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Position {
    /// Symbol before the number (e.g. `£1,234.56`).
    Before,
    /// Symbol after the number (e.g. `1.234,56 €`).
    After,
}

/// Per-locale money format configuration.
struct MoneyLocale {
    decimal_sep: &'static str,
    thousands_sep: &'static str,
    /// Grouping starts when the integer part has at least this many digits
    /// (4 for most locales, 5 for es/it/pl per CLDR `minimumGroupingDigits`).
    group_from_digits: u8,
    position: Position,
    /// Glue between number and symbol when the currency has a local symbol.
    symbol_glue: &'static str,
    /// Glue between number and the ISO code fallback.
    code_glue: &'static str,
    /// Negative sign (ASCII hyphen or U+2212).
    minus: &'static str,
    /// For `Position::Before`: whether the minus precedes the symbol
    /// (`-£97.97`) or follows it (`€ -97,97`).
    minus_before_symbol: bool,
    /// Locale-specific currency symbols; currencies missing here fall back
    /// to their ISO 4217 code (matching Intl's code-with-NBSP rendering).
    symbols: &'static [(&'static str, &'static str)],
}

impl MoneyLocale {
    fn symbol(&self, currency: &str) -> Option<&'static str> {
        self.symbols
            .iter()
            .find(|(code, _)| *code == currency)
            .map(|(_, symbol)| *symbol)
    }
}

/// All 11 supported locales. The en entry is also the fallback for unknown
/// locales, matching the frontend's `Intl.NumberFormat('en', ...)` default.
const LOCALES: &[(&str, MoneyLocale)] = &[
    (
        "en",
        MoneyLocale {
            decimal_sep: ".",
            thousands_sep: ",",
            group_from_digits: 4,
            position: Position::Before,
            symbol_glue: "",
            code_glue: NBSP,
            minus: "-",
            minus_before_symbol: true,
            symbols: &[("GBP", "\u{00a3}"), ("EUR", "\u{20ac}"), ("USD", "$")],
        },
    ),
    (
        "sv",
        MoneyLocale {
            decimal_sep: ",",
            thousands_sep: NBSP,
            group_from_digits: 4,
            position: Position::After,
            symbol_glue: NBSP,
            code_glue: NBSP,
            minus: MINUS_SIGN,
            minus_before_symbol: false,
            symbols: &[
                ("SEK", "kr"),
                ("EUR", "\u{20ac}"),
                ("USD", "US$"),
                ("DKK", "Dkr"),
                ("NOK", "Nkr"),
            ],
        },
    ),
    (
        "de",
        MoneyLocale {
            decimal_sep: ",",
            thousands_sep: ".",
            group_from_digits: 4,
            position: Position::After,
            symbol_glue: NBSP,
            code_glue: NBSP,
            minus: "-",
            minus_before_symbol: false,
            symbols: &[("GBP", "\u{00a3}"), ("EUR", "\u{20ac}"), ("USD", "$")],
        },
    ),
    (
        "fr",
        MoneyLocale {
            decimal_sep: ",",
            thousands_sep: NNBSP,
            group_from_digits: 4,
            position: Position::After,
            symbol_glue: NBSP,
            code_glue: NBSP,
            minus: "-",
            minus_before_symbol: false,
            symbols: &[("GBP", "\u{00a3}GB"), ("EUR", "\u{20ac}"), ("USD", "$US")],
        },
    ),
    (
        "es",
        MoneyLocale {
            decimal_sep: ",",
            thousands_sep: ".",
            group_from_digits: 5,
            position: Position::After,
            symbol_glue: NBSP,
            code_glue: NBSP,
            minus: "-",
            minus_before_symbol: false,
            symbols: &[("EUR", "\u{20ac}"), ("USD", "US$")],
        },
    ),
    (
        "it",
        MoneyLocale {
            decimal_sep: ",",
            thousands_sep: ".",
            group_from_digits: 5,
            position: Position::After,
            symbol_glue: NBSP,
            code_glue: NBSP,
            minus: "-",
            minus_before_symbol: false,
            symbols: &[("GBP", "\u{00a3}"), ("EUR", "\u{20ac}")],
        },
    ),
    (
        "nl",
        MoneyLocale {
            decimal_sep: ",",
            thousands_sep: ".",
            group_from_digits: 4,
            position: Position::Before,
            symbol_glue: NBSP,
            code_glue: NBSP,
            minus: "-",
            minus_before_symbol: false,
            symbols: &[("GBP", "\u{00a3}"), ("EUR", "\u{20ac}"), ("USD", "US$")],
        },
    ),
    (
        "da",
        MoneyLocale {
            decimal_sep: ",",
            thousands_sep: ".",
            group_from_digits: 4,
            position: Position::After,
            symbol_glue: NBSP,
            code_glue: NBSP,
            minus: "-",
            minus_before_symbol: false,
            symbols: &[
                ("GBP", "\u{00a3}"),
                ("EUR", "\u{20ac}"),
                ("USD", "US$"),
                ("DKK", "kr."),
            ],
        },
    ),
    (
        "no",
        MoneyLocale {
            decimal_sep: ",",
            thousands_sep: NBSP,
            group_from_digits: 4,
            position: Position::After,
            symbol_glue: NBSP,
            code_glue: NBSP,
            minus: MINUS_SIGN,
            minus_before_symbol: false,
            symbols: &[("GBP", "\u{00a3}"), ("EUR", "\u{20ac}"), ("NOK", "kr")],
        },
    ),
    (
        "fi",
        MoneyLocale {
            decimal_sep: ",",
            thousands_sep: NBSP,
            group_from_digits: 4,
            position: Position::After,
            symbol_glue: NBSP,
            code_glue: NBSP,
            minus: MINUS_SIGN,
            minus_before_symbol: false,
            symbols: &[("GBP", "\u{00a3}"), ("EUR", "\u{20ac}"), ("USD", "$")],
        },
    ),
    (
        "pl",
        MoneyLocale {
            decimal_sep: ",",
            thousands_sep: NBSP,
            group_from_digits: 5,
            position: Position::After,
            symbol_glue: NBSP,
            code_glue: NBSP,
            minus: "-",
            minus_before_symbol: false,
            symbols: &[("EUR", "\u{20ac}"), ("PLN", "z\u{0142}")],
        },
    ),
];

fn locale_for(locale: &str) -> &'static MoneyLocale {
    LOCALES
        .iter()
        .find(|(code, _)| *code == locale)
        .map_or(&LOCALES[0].1, |(_, cfg)| cfg)
}

/// Group the integer part with the locale's thousands separator, starting
/// when the integer part reaches `group_from_digits` digits (es/it/pl only
/// group from 5 digits per CLDR `minimumGroupingDigits`).
fn group_integer(int_part: &str, cfg: &MoneyLocale) -> String {
    if int_part.len() < cfg.group_from_digits as usize {
        return int_part.to_string();
    }
    let mut out = String::new();
    for (i, ch) in int_part.chars().rev().enumerate() {
        if i > 0 && i % 3 == 0 {
            out.push_str(cfg.thousands_sep);
        }
        out.push(ch);
    }
    out.chars().rev().collect()
}

/// Normalize a rounded amount into `(integer_part, fractional_2)` strings.
fn split_amount(amount: Decimal) -> (String, String) {
    let text = amount.to_string();
    match text.split_once('.') {
        Some((int, frac)) => {
            let mut frac = frac.to_string();
            while frac.len() < 2 {
                frac.push('0');
            }
            frac.truncate(2);
            (int.to_string(), frac)
        }
        None => (text, "00".to_string()),
    }
}

/// Format a money amount in a currency using the locale's number
/// conventions, mirroring the frontend's `Intl.NumberFormat`. The result
/// is self-describing (symbol or ISO code included).
///
/// Unknown locales fall back to `en`; unknown currencies fall back to the
/// ISO code — both matching frontend Intl behavior.
#[must_use]
pub fn format_money(amount: Decimal, currency: &str, locale: &str) -> String {
    let cfg = locale_for(locale);
    let symbol = cfg.symbol(currency);
    let glue = if symbol.is_some() {
        cfg.symbol_glue
    } else {
        cfg.code_glue
    };
    let token = symbol.unwrap_or(currency);

    let rounded = amount.round_dp(2);
    let negative = rounded.is_sign_negative();
    let (int_part, frac_part) = split_amount(rounded.abs());
    let grouped = group_integer(&int_part, cfg);
    let number = format!("{grouped}{}{frac_part}", cfg.decimal_sep);
    let minus = if negative { cfg.minus } else { "" };

    match cfg.position {
        Position::After => format!("{minus}{number}{glue}{token}"),
        Position::Before if negative && cfg.minus_before_symbol => {
            format!("{minus}{token}{glue}{number}")
        }
        Position::Before if negative => format!("{token}{glue}{minus}{number}"),
        Position::Before => format!("{token}{glue}{number}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal::Decimal;

    fn dec(s: &str) -> Decimal {
        Decimal::from_str_exact(s).expect("valid decimal")
    }

    #[test]
    fn en_formats_symbol_and_code_currencies() {
        assert_eq!(
            format_money(dec("1234.56"), "GBP", "en"),
            "\u{00a3}1,234.56"
        );
        assert_eq!(
            format_money(dec("1234.56"), "EUR", "en"),
            "\u{20ac}1,234.56"
        );
        assert_eq!(format_money(dec("1234.56"), "USD", "en"), "$1,234.56");
        // Foreign codes render before with NBSP, matching Intl en.
        assert_eq!(
            format_money(dec("1234.56"), "SEK", "en"),
            "SEK\u{a0}1,234.56"
        );
        assert_eq!(
            format_money(dec("1234.56"), "PLN", "en"),
            "PLN\u{a0}1,234.56"
        );
    }

    #[test]
    fn sv_formats_after_with_nbsp() {
        assert_eq!(
            format_money(dec("1234.56"), "SEK", "sv"),
            "1\u{a0}234,56\u{a0}kr"
        );
        assert_eq!(
            format_money(dec("1234.56"), "EUR", "sv"),
            "1\u{a0}234,56\u{a0}\u{20ac}"
        );
        assert_eq!(
            format_money(dec("1234.56"), "GBP", "sv"),
            "1\u{a0}234,56\u{a0}GBP"
        );
    }

    #[test]
    fn de_formats_dot_thousands() {
        assert_eq!(
            format_money(dec("1234.56"), "EUR", "de"),
            "1.234,56\u{a0}\u{20ac}"
        );
        assert_eq!(
            format_money(dec("1234.56"), "GBP", "de"),
            "1.234,56\u{a0}\u{00a3}"
        );
    }

    #[test]
    fn fr_uses_narrow_nbsp_thousands() {
        assert_eq!(
            format_money(dec("1234.56"), "EUR", "fr"),
            "1\u{202f}234,56\u{a0}\u{20ac}"
        );
        assert_eq!(
            format_money(dec("1234.56"), "GBP", "fr"),
            "1\u{202f}234,56\u{a0}\u{00a3}GB"
        );
    }

    #[test]
    fn es_it_pl_only_group_from_five_digits() {
        // 4 digits: no grouping; 5+ digits: grouped.
        assert_eq!(
            format_money(dec("1234.56"), "EUR", "es"),
            "1234,56\u{a0}\u{20ac}"
        );
        assert_eq!(
            format_money(dec("12345.67"), "EUR", "es"),
            "12.345,67\u{a0}\u{20ac}"
        );
        assert_eq!(
            format_money(dec("1234.56"), "EUR", "it"),
            "1234,56\u{a0}\u{20ac}"
        );
        assert_eq!(
            format_money(dec("1234567.89"), "EUR", "it"),
            "1.234.567,89\u{a0}\u{20ac}"
        );
        assert_eq!(
            format_money(dec("1234.56"), "PLN", "pl"),
            "1234,56\u{a0}z\u{0142}"
        );
        assert_eq!(
            format_money(dec("123456.78"), "PLN", "pl"),
            "123\u{a0}456,78\u{a0}z\u{0142}"
        );
    }

    #[test]
    fn nl_symbols_before_with_nbsp() {
        assert_eq!(
            format_money(dec("1234.56"), "EUR", "nl"),
            "\u{20ac}\u{a0}1.234,56"
        );
        assert_eq!(
            format_money(dec("1234.56"), "SEK", "nl"),
            "SEK\u{a0}1.234,56"
        );
    }

    #[test]
    fn da_no_fi_locale_symbols() {
        assert_eq!(
            format_money(dec("1234.56"), "DKK", "da"),
            "1.234,56\u{a0}kr."
        );
        assert_eq!(
            format_money(dec("1234.56"), "NOK", "no"),
            "1\u{a0}234,56\u{a0}kr"
        );
        assert_eq!(
            format_money(dec("1234.56"), "EUR", "fi"),
            "1\u{a0}234,56\u{a0}\u{20ac}"
        );
    }

    #[test]
    fn negative_sign_placement_matches_intl() {
        // en: minus before symbol; sv/no/fi: U+2212 before number; nl: after symbol.
        assert_eq!(format_money(dec("-97.97"), "GBP", "en"), "-\u{00a3}97.97");
        assert_eq!(
            format_money(dec("-97.97"), "SEK", "sv"),
            "\u{2212}97,97\u{a0}kr"
        );
        assert_eq!(
            format_money(dec("-97.97"), "NOK", "no"),
            "\u{2212}97,97\u{a0}kr"
        );
        assert_eq!(
            format_money(dec("-97.97"), "EUR", "fi"),
            "\u{2212}97,97\u{a0}\u{20ac}"
        );
        assert_eq!(
            format_money(dec("-97.97"), "EUR", "de"),
            "-97,97\u{a0}\u{20ac}"
        );
        assert_eq!(
            format_money(dec("-97.97"), "EUR", "nl"),
            "\u{20ac}\u{a0}-97,97"
        );
    }

    #[test]
    fn zero_and_rounding() {
        assert_eq!(format_money(dec("0"), "GBP", "en"), "\u{00a3}0.00");
        assert_eq!(format_money(dec("97.974"), "GBP", "en"), "\u{00a3}97.97");
        assert_eq!(format_money(dec("97.976"), "GBP", "en"), "\u{00a3}97.98");
        assert_eq!(
            format_money(dec("1000"), "SEK", "sv"),
            "1\u{a0}000,00\u{a0}kr"
        );
    }

    #[test]
    fn unknown_locale_and_currency_fall_back_safely() {
        // Unknown locale → en conventions; unknown currency → ISO code.
        assert_eq!(
            format_money(dec("1234.56"), "GBP", "zz"),
            "\u{00a3}1,234.56"
        );
        assert_eq!(
            format_money(dec("1234.56"), "XXX", "en"),
            "XXX\u{a0}1,234.56"
        );
    }
}
