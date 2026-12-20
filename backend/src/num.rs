use rust_decimal::Decimal;

/// Python's `float(Decimal)`: the correctly rounded nearest `f64`.
pub fn to_f64(value: Decimal) -> f64 {
    value
        .to_string()
        .parse()
        .expect("a Decimal always formats as a valid float literal")
}

/// Python's `round(x, ndigits)` for floats: round half to even on the exact binary value.
pub fn py_round(x: f64, ndigits: usize) -> f64 {
    format!("{x:.ndigits$}")
        .parse()
        .expect("a formatted float always parses back")
}

/// Python's built-in `sum()` over floats (3.12+), which uses Neumaier compensated summation.
pub fn py_sum(values: impl IntoIterator<Item = f64>) -> f64 {
    let mut sum = 0.0_f64;
    let mut compensation = 0.0_f64;
    for x in values {
        let t = sum + x;
        if sum.abs() >= x.abs() {
            compensation += (sum - t) + x;
        } else {
            compensation += (x - t) + sum;
        }
        sum = t;
    }
    if compensation != 0.0 && compensation.is_finite() {
        sum += compensation;
    }
    sum
}

#[cfg(test)]
mod tests {
    use super::*;

    // Expected values were produced by CPython 3.13 (`float(Decimal(..))`, `round`, `sum`).

    #[test]
    fn to_f64_matches_python_float_of_decimal() {
        for (raw, expected) in [
            ("10.000000", 10.0),
            ("0.000001", 0.000001),
            ("2450.123456", 2450.123456),
            ("-3.500000", -3.5),
            ("999999999999.999999", 999999999999.999999),
            ("0.100000", 0.1),
            ("0E-6", 0.0),
        ] {
            assert_eq!(to_f64(raw.parse().unwrap()), expected, "{raw}");
        }
    }

    #[test]
    fn py_round_matches_python_round() {
        for (x, n, expected) in [
            (0.125, 2, 0.12),
            (0.375, 2, 0.38),
            (2.5, 0, 2.0),
            (1.5, 0, 2.0),
            (0.5, 0, 0.0),
            (2.675, 2, 2.67),
            (1.005, 2, 1.0),
            (0.045, 2, 0.04),
            (99.99995, 4, 99.9999),
            (1234.56785, 4, 1234.5678),
            (2108.3849999999998, 2, 2108.38),
            (1814.5049999999999, 2, 1814.5),
        ] {
            assert_eq!(py_round(x, n), expected, "round({x}, {n})");
        }
    }

    #[test]
    fn py_round_keeps_negative_zero() {
        assert!(py_round(-0.5, 0).is_sign_negative());
        assert!(py_round(-0.00001, 2).is_sign_negative());
    }

    #[test]
    fn py_sum_matches_python_sum_not_naive_addition() {
        let cases: [(&[f64], f64); 6] = [
            (&[], 0.0),
            (&[0.1, 0.2, 0.3], 0.6),
            (&[1e16, 1.0, -1e16], 1.0),
            (
                &[-0.07047915264865931, 36944457940.772, -51747.66866038625],
                36944406193.03287,
            ),
            (
                &[28430464295.71812, 0.06609137766524427, -28237.354712440574],
                28430436058.4295,
            ),
            (
                &[
                    -3182228729.340888,
                    8725.919984161592,
                    -0.053441044992143256,
                    81963.17893323445,
                    -0.08569547087299849,
                ],
                -3182138040.3811073,
            ),
        ];
        for (values, expected) in cases {
            assert_eq!(py_sum(values.iter().copied()), expected, "{values:?}");
        }
    }
}
