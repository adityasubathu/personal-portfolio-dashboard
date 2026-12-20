use rust_decimal::Decimal;
use serde::Serialize;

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

/// numpy's `round(np.float64(x), ndigits)`: `rint(x * 10**ndigits) / 10**ndigits`.
/// It differs from Python's `round()` (e.g. 2.675 → 2.68 here, 2.67 in Python).
pub fn np_round(x: f64, ndigits: i32) -> f64 {
    let scale = 10_f64.powi(ndigits);
    (x * scale).round_ties_even() / scale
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

/// Python's `Decimal(float)`: the exact binary value in decimal, which is how asyncpg binds a
/// float into a `NUMERIC` column (PostgreSQL then rounds it half away from zero). Eighty places
/// are exact for every `|x| >= 2**-28`; below that the digits cut off cannot change a 6-place
/// rounding. Bind it as text with a `::numeric` cast.
pub fn exact_decimal(x: f64) -> String {
    format!("{x:.80}")
}

/// A number as Python emits it in JSON: `sum()` over nothing is the int `0` (`0`, not `0.0`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(untagged)]
pub enum PyNumber {
    Int(i64),
    Float(f64),
}

/// Python's `round(sum(values), ndigits)` over floats, keeping the int `0` of an empty sum.
pub fn py_round_sum(values: impl IntoIterator<Item = f64>, ndigits: usize) -> PyNumber {
    let mut values = values.into_iter().peekable();
    if values.peek().is_none() {
        PyNumber::Int(0)
    } else {
        PyNumber::Float(py_round(py_sum(values), ndigits))
    }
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
    fn np_round_matches_numpy_round() {
        // Expected values from numpy 2.5.5: `float(round(np.float64(x), n))`.
        for (x, n, expected) in [
            (2.675, 2, 2.68),
            (0.285, 2, 0.28),
            (1.005, 2, 1.0),
            (81613.555, 2, 81613.55),
            (4849.725, 2, 4849.73),
            (18313.795, 2, 18313.79),
            (19014.84, 2, 19014.84),
            (0.125, 2, 0.12),
            (-2.675, 2, -2.68),
            (1234.5678, 2, 1234.57),
            (2.5, 0, 2.0),
        ] {
            assert_eq!(np_round(x, n), expected, "round(np.float64({x}), {n})");
        }
        assert!(np_round(-0.001, 2).is_sign_negative());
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

    #[test]
    fn py_round_sum_keeps_the_int_zero_of_an_empty_sum() {
        let json = |n: PyNumber| serde_json::to_string(&n).unwrap();
        assert_eq!(json(py_round_sum([], 2)), "0");
        assert_eq!(json(py_round_sum([0.0], 2)), "0.0");
        assert_eq!(json(py_round_sum([0.125, 1.0], 2)), "1.12");
    }

    #[test]
    fn exact_decimal_is_the_binary_value() {
        assert_eq!(
            exact_decimal(0.1),
            format!(
                "0.1000000000000000055511151231257827021181583404541015625{}",
                "0".repeat(25)
            )
        );
        assert_eq!(
            exact_decimal(0.0078125),
            format!("0.0078125{}", "0".repeat(73))
        );
        assert_eq!(exact_decimal(-2.5), format!("-2.5{}", "0".repeat(79)));
    }
}
