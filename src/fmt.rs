//! Formatação de números para a interface, em inglês americano (ponto decimal).
//!
//! Bytes em unidade binária com os rótulos do Gerenciador de Tarefas ("GB" = 2^30), para os
//! valores baterem com ele (ver `docs/divergences.md`). Bits de rede em unidade decimal.

/// Formats `args` on the stack and returns it as one exact-size `String` (the only heap
/// allocation), with the interface's decimal separator applied in place. Text longer than the
/// stack buffer (huge `f64`s) takes the heap path with the same result.
fn localized(args: std::fmt::Arguments<'_>) -> String {
    use std::io::Write;
    let mut buf = [0u8; 48];
    let mut w: &mut [u8] = &mut buf;
    if w.write_fmt(args).is_ok() {
        let rem = w.len();
        let n = buf.len() - rem;
        let out = &mut buf[..n];
        crate::i18n::decimal_bytes(out);
        if let Ok(s) = std::str::from_utf8(out) {
            return s.to_owned();
        }
    }
    crate::i18n::decimal(std::fmt::format(args))
}

/// Número com `dec` casas, com o separador decimal do idioma da interface.
pub fn num(v: f64, dec: usize) -> String {
    localized(format_args!("{v:.dec$}"))
}

pub fn pct(v: f64) -> String {
    localized(format_args!("{v:.1}%"))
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
        localized(format_args!("{x:.1} {}", UNITS[u]))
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
        localized(format_args!("{x:.1} {}", UNITS[u]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_allocation_per_formatted_value_in_both_languages() {
        use crate::alloc_count::allocations;
        use crate::i18n::{self, Lang};
        for lang in [Lang::EnUs, Lang::PtBr] {
            i18n::set(lang);
            let (s, n) = allocations(|| bytes(512_110_190_592));
            let (p, np) = allocations(|| pct(12.34));
            let (b, nb) = allocations(|| bits(10e9));
            i18n::set(Lang::EnUs);
            assert_eq!((n, np, nb), (1, 1, 1), "{lang:?}");
            let want = if lang == Lang::PtBr {
                ["476,9 GB", "12,3%", "10,0 Gbps"]
            } else {
                ["476.9 GB", "12.3%", "10.0 Gbps"]
            };
            assert_eq!([s.as_str(), p.as_str(), b.as_str()], want);
        }
        // Longer than the stack buffer: same text through the heap path.
        assert_eq!(num(1e60, 1), format!("{:.1}", 1e60));
    }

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
