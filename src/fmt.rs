//! Formatação de números para a interface, em inglês americano (ponto decimal).
//!
//! Bytes em unidade binária com os rótulos do Gerenciador de Tarefas ("GB" = 2^30), para os
//! valores baterem com ele (ver `docs/divergences.md`). Bits de rede em unidade decimal.

/// Número com `dec` casas, com o separador decimal do idioma da interface.
pub fn num(v: f64, dec: usize) -> String {
    crate::i18n::decimal(format!("{v:.dec$}"))
}

pub fn pct(v: f64) -> String {
    format!("{}%", num(v, 1))
}

/// Bytes em unidade binária (B, KB, MB, GB, TB com base 1024).
pub fn bytes(v: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut x = v as f64;
    let mut u = 0;
    // Compares the value as shown (one decimal): 1023.96 KB is shown as "1.0 MB", not "1024.0 KB".
    while (x * 10.0).round() >= 10_240.0 && u < UNITS.len() - 1 {
        x /= 1024.0;
        u += 1;
    }
    if u == 0 {
        format!("{v} B")
    } else {
        format!("{} {}", num(x, 1), UNITS[u])
    }
}

/// bit/s em unidade decimal (bps, Kbps, Mbps, Gbps).
pub fn bits(v: f64) -> String {
    const UNITS: [&str; 4] = ["bps", "Kbps", "Mbps", "Gbps"];
    let mut x = v;
    let mut u = 0;
    // Compares the value as shown (no decimal in bps, one above): 999.97 bps is "1.0 Kbps".
    let shown = |x: f64, u: usize| {
        if u == 0 {
            x.round()
        } else {
            (x * 10.0).round() / 10.0
        }
    };
    while shown(x, u) >= 1000.0 && u < UNITS.len() - 1 {
        x /= 1000.0;
        u += 1;
    }
    if u == 0 {
        format!("{x:.0} {}", UNITS[0])
    } else {
        format!("{} {}", num(x, 1), UNITS[u])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formatos() {
        assert_eq!(num(1.25, 1), "1.2");
        assert_eq!(pct(12.34), "12.3%");
        assert_eq!(bytes(512), "512 B");
        assert_eq!(bytes(512_110_190_592), "476.9 GB");
        assert_eq!(bits(10e9), "10.0 Gbps");
        assert_eq!(bits(999.0), "999 bps");
        // Rounding never shows the next unit's worth (found by the property tests).
        assert_eq!(bytes(1_048_575), "1.0 MB");
        assert_eq!(bytes(1023), "1023 B");
        assert_eq!(bits(999.97), "1.0 Kbps");
        assert_eq!(bits(999_960.0), "1.0 Mbps");
    }
}

#[cfg(test)]
mod properties {
    use super::*;
    use proptest::prelude::*;

    /// "476.9 GB" -> (476.9, "GB").
    fn split(s: &str) -> (f64, &str) {
        let (n, unit) = s.split_once(' ').expect("number and unit");
        (n.parse().expect("number"), unit)
    }

    /// Any value, or one close to a unit boundary (where rounding to one decimal can show the
    /// next unit's worth: 1023.96 KB).
    fn byte_count() -> impl Strategy<Value = u64> {
        prop_oneof![
            any::<u64>(),
            (0u32..5, 0u64..2048).prop_map(|(k, d)| (1024u64.pow(k + 1)).saturating_sub(d)),
        ]
    }

    fn bit_rate() -> impl Strategy<Value = f64> {
        prop_oneof![
            0.0f64..1e13,
            (0i32..4, 0.0f64..2.0).prop_map(|(k, d)| 1000f64.powi(k + 1) - d * 1000f64.powi(k)),
        ]
    }

    proptest! {
        /// The shown number stays below the next unit (no "1024.0 KB") and reads back as the
        /// input to within half of the last shown digit.
        #[test]
        fn bytes_shows_the_largest_unit_that_fits(v in byte_count()) {
            let shown = bytes(v);
            let (n, unit) = split(&shown);
            let units = ["B", "KB", "MB", "GB", "TB"];
            let idx = units.iter().position(|&u| u == unit).expect("known unit");
            if idx < units.len() - 1 {
                prop_assert!(n < 1024.0, "{}", shown);
            }
            if idx > 0 {
                prop_assert!(n >= 1.0, "{}", shown);
            }
            let scale = 1024f64.powi(i32::try_from(idx).expect("small"));
            let half_digit = if idx == 0 { 0.0 } else { 0.05 };
            let err = (n * scale - v as f64).abs();
            prop_assert!(err <= (half_digit + 1e-9) * scale + 1e-6 * v as f64, "{}", shown);
        }

        #[test]
        fn bits_shows_the_largest_unit_that_fits(v in bit_rate()) {
            let shown = bits(v);
            let (n, unit) = split(&shown);
            let units = ["bps", "Kbps", "Mbps", "Gbps"];
            let idx = units.iter().position(|&u| u == unit).expect("known unit");
            if idx < units.len() - 1 {
                prop_assert!(n < 1000.0, "{}", shown);
            }
            let scale = 1000f64.powi(i32::try_from(idx).expect("small"));
            let half_digit = if idx == 0 { 0.5 } else { 0.05 };
            let err = (n * scale - v).abs();
            prop_assert!(err <= (half_digit + 1e-9) * scale + 1e-9 * v, "{}", shown);
        }
    }
}
