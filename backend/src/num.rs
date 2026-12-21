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

/// Python's `float(str)`: surrounding whitespace ignored, `_` allowed between digits, `inf`,
/// `infinity` and `nan` in any case with an optional sign. `None` where Python raises
/// `ValueError` (non-ASCII digits, which Python also accepts, are rejected here).
pub fn py_float(raw: &str) -> Option<f64> {
    let text = raw.trim();
    let bytes = text.as_bytes();
    for (i, &b) in bytes.iter().enumerate() {
        if b == b'_' {
            let digit_before = i > 0 && bytes[i - 1].is_ascii_digit();
            let digit_after = bytes.get(i + 1).is_some_and(u8::is_ascii_digit);
            if !digit_before || !digit_after {
                return None;
            }
        }
    }
    let text = text.replace('_', "");
    let unsigned = text.strip_prefix(['+', '-']).unwrap_or(&text);
    let lower = unsigned.to_ascii_lowercase();
    if !matches!(lower.as_str(), "inf" | "infinity" | "nan") {
        let mut chars = unsigned.chars().peekable();
        let mut digits = 0;
        while chars.next_if(char::is_ascii_digit).is_some() {
            digits += 1;
        }
        if chars.next_if_eq(&'.').is_some() {
            while chars.next_if(char::is_ascii_digit).is_some() {
                digits += 1;
            }
        }
        if digits == 0 {
            return None;
        }
        if chars.next_if(|c| *c == 'e' || *c == 'E').is_some() {
            chars.next_if(|c| *c == '+' || *c == '-');
            let mut exp_digits = 0;
            while chars.next_if(char::is_ascii_digit).is_some() {
                exp_digits += 1;
            }
            if exp_digits == 0 {
                return None;
            }
        }
        if chars.next().is_some() {
            return None;
        }
    }
    text.parse().ok()
}

/// Python's `repr(float)`: shortest round-trip digits, positional for exponents -4..16 (with a
/// trailing `.0` for whole numbers), otherwise `1.5e+16` / `1e-05` style.
pub fn float_repr(x: f64) -> String {
    if x.is_nan() {
        return "nan".into();
    }
    if x.is_infinite() {
        return if x > 0.0 { "inf" } else { "-inf" }.into();
    }
    let sci = format!("{:e}", x.abs());
    let (mantissa, exp) = sci
        .split_once('e')
        .expect("LowerExp always has an exponent");
    let exp: i32 = exp.parse().expect("LowerExp exponent is an integer");
    let digits: String = mantissa.chars().filter(char::is_ascii_digit).collect();
    let sign = if x.is_sign_negative() { "-" } else { "" };
    if (-4..16).contains(&exp) {
        let body = if exp < 0 {
            format!("0.{}{digits}", "0".repeat((-exp - 1) as usize))
        } else {
            let point = exp as usize + 1;
            if digits.len() <= point {
                format!("{digits}{}.0", "0".repeat(point - digits.len()))
            } else {
                format!("{}.{}", &digits[..point], &digits[point..])
            }
        };
        format!("{sign}{body}")
    } else {
        let mantissa = if digits.len() == 1 {
            digits
        } else {
            format!("{}.{}", &digits[..1], &digits[1..])
        };
        let exp_sign = if exp < 0 { '-' } else { '+' };
        format!("{sign}{mantissa}e{exp_sign}{:02}", exp.abs())
    }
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

/// Python arithmetic on `int | float`: `+`, `-` and `*` of two ints stay an int, anything with a
/// float is a float, and `/` is always a float. Used where Python mixes `dict.get(key, 0)` with
/// float values, so the int `0` reaches the JSON as `0`.
impl PyNumber {
    pub fn as_f64(self) -> f64 {
        match self {
            Self::Int(i) => i as f64,
            Self::Float(x) => x,
        }
    }

    /// Python's `round(x, ndigits)`: an int stays the same int.
    pub fn round(self, ndigits: usize) -> Self {
        match self {
            Self::Int(i) => Self::Int(i),
            Self::Float(x) => Self::Float(py_round(x, ndigits)),
        }
    }

    pub fn abs(self) -> Self {
        match self {
            Self::Int(i) => Self::Int(i.abs()),
            Self::Float(x) => Self::Float(x.abs()),
        }
    }

    /// A number read back from a JSON value built from a `PyNumber` (`null`, from a NaN, is NaN).
    pub fn of(value: &serde_json::Value) -> Self {
        match value.as_i64() {
            Some(i) => Self::Int(i),
            None => Self::Float(value.as_f64().unwrap_or(f64::NAN)),
        }
    }

    fn combine(self, other: Self, int: fn(i64, i64) -> i64, float: fn(f64, f64) -> f64) -> Self {
        match (self, other) {
            (Self::Int(a), Self::Int(b)) => Self::Int(int(a, b)),
            _ => Self::Float(float(self.as_f64(), other.as_f64())),
        }
    }
}

impl From<f64> for PyNumber {
    fn from(x: f64) -> Self {
        Self::Float(x)
    }
}

impl std::ops::Add for PyNumber {
    type Output = Self;
    fn add(self, other: Self) -> Self {
        self.combine(other, |a, b| a + b, |a, b| a + b)
    }
}

impl std::ops::Sub for PyNumber {
    type Output = Self;
    fn sub(self, other: Self) -> Self {
        self.combine(other, |a, b| a - b, |a, b| a - b)
    }
}

impl std::ops::Mul for PyNumber {
    type Output = Self;
    fn mul(self, other: Self) -> Self {
        self.combine(other, |a, b| a * b, |a, b| a * b)
    }
}

impl std::ops::Div for PyNumber {
    type Output = Self;
    fn div(self, other: Self) -> Self {
        Self::Float(self.as_f64() / other.as_f64())
    }
}

/// Python's built-in `sum()` over `int | float` values: the int `0` when every value is an int
/// (or there is none), otherwise the compensated float sum.
pub fn py_sum_numbers(values: impl IntoIterator<Item = PyNumber>) -> PyNumber {
    let values: Vec<PyNumber> = values.into_iter().collect();
    if values.iter().all(|v| matches!(v, PyNumber::Int(_))) {
        PyNumber::Int(
            values
                .iter()
                .map(|v| match v {
                    PyNumber::Int(i) => *i,
                    PyNumber::Float(_) => 0,
                })
                .sum(),
        )
    } else {
        PyNumber::Float(py_sum(values.into_iter().map(PyNumber::as_f64)))
    }
}

/// Python's `Decimal == float`: exact comparison of the two values. SQLAlchemy uses it to skip
/// the UPDATE when a float is assigned to a `Numeric` attribute that already holds that value
/// (`Decimal("20.25") == 20.25`, but `Decimal("18.20") != 18.2`).
pub fn decimal_eq_float(d: Decimal, x: f64) -> bool {
    if !x.is_finite() {
        return false;
    }
    if x == 0.0 {
        return d.is_zero();
    }
    let exact = exact_decimal(x);
    let exact = exact.trim_end_matches('0').trim_end_matches('.');
    exact != "0" && exact != "-0" && exact == d.normalize().to_string()
}

/// Python's `f"{x:,.{decimals}f}"`: fixed decimals with `,` between thousands.
pub fn py_format_grouped(x: f64, decimals: usize) -> String {
    let text = format!("{x:.decimals$}");
    let (sign, unsigned) = match text.strip_prefix('-') {
        Some(rest) => ("-", rest),
        None => ("", text.as_str()),
    };
    if !unsigned.starts_with(|c: char| c.is_ascii_digit()) {
        return text;
    }
    let (whole, fraction) = match unsigned.split_once('.') {
        Some((whole, fraction)) => (whole, Some(fraction)),
        None => (unsigned, None),
    };
    let mut grouped = String::new();
    for (i, digit) in whole.chars().enumerate() {
        if i > 0 && (whole.len() - i) % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(digit);
    }
    match fraction {
        Some(fraction) => format!("{sign}{grouped}.{fraction}"),
        None => format!("{sign}{grouped}"),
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
    fn py_number_arithmetic_keeps_python_ints() {
        use PyNumber::{Float, Int};
        let json = |n: PyNumber| serde_json::to_string(&n).unwrap();
        assert_eq!(Int(0) + Int(0), Int(0));
        assert_eq!(Int(0) - Float(1.5), Float(-1.5));
        assert_eq!(Int(50) * Float(0.5), Float(25.0));
        assert_eq!(Int(0) / Int(5), Float(0.0));
        assert_eq!(json(Int(0).round(2)), "0");
        assert_eq!(json(Float(2.675).round(2)), "2.67");
        assert_eq!(Float(-2.5).abs(), Float(2.5));
        assert_eq!(PyNumber::of(&serde_json::json!(0)), Int(0));
        assert_eq!(PyNumber::of(&serde_json::json!(0.0)), Float(0.0));
        assert!(PyNumber::of(&serde_json::Value::Null).as_f64().is_nan());
        // Expected values from CPython 3.14 `sum()`.
        assert_eq!(json(py_sum_numbers([Int(0), Int(0)])), "0");
        assert_eq!(json(py_sum_numbers([])), "0");
        assert_eq!(py_sum_numbers([Int(0), Float(1.5), Int(0)]), Float(1.5));
        assert_eq!(
            py_sum_numbers([Float(0.1), Float(0.2), Float(0.3)]),
            Float(0.6)
        );
    }

    #[test]
    fn decimal_eq_float_matches_python() {
        // Expected values from CPython 3.14 `Decimal(s) == x`.
        let d = |s: &str| s.parse::<Decimal>().unwrap();
        assert!(!decimal_eq_float(d("18.20"), 18.2));
        assert!(decimal_eq_float(d("20.25"), 20.25));
        assert!(decimal_eq_float(d("50.00"), 50.0));
        assert!(decimal_eq_float(d("0.00"), -0.0));
        assert!(decimal_eq_float(d("-1.50"), -1.5));
        assert!(!decimal_eq_float(d("0.10"), 0.1));
        assert!(!decimal_eq_float(d("0.00"), 1e-300));
        assert!(!decimal_eq_float(d("1.00"), f64::NAN));
    }

    #[test]
    fn py_format_grouped_matches_python_format() {
        // Expected values from CPython 3.14 `f"{x:,.Nf}"`.
        for (x, decimals, expected) in [
            (1234567.5, 0, "1,234,568"),
            (-1234.5, 0, "-1,234"),
            (0.5, 0, "0"),
            (999.5, 0, "1,000"),
            (98499.4, 0, "98,499"),
            (-0.4, 0, "-0"),
            (1000000.0, 0, "1,000,000"),
            (123.0, 0, "123"),
            (0.0, 0, "0"),
            (2.5, 0, "2"),
            (12345678901.0, 0, "12,345,678,901"),
            (1234.5678, 2, "1,234.57"),
            (-1234567.891, 1, "-1,234,567.9"),
        ] {
            assert_eq!(py_format_grouped(x, decimals), expected, "{x}");
        }
        assert_eq!(py_format_grouped(f64::INFINITY, 0), "inf");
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

    #[test]
    fn py_float_matches_python_float() {
        // Expected values from CPython 3.14 `float(s)`; `None` where it raises ValueError.
        let cases: [(&str, Option<f64>); 20] = [
            ("inf", Some(f64::INFINITY)),
            ("-Infinity", Some(f64::NEG_INFINITY)),
            ("1_0", Some(10.0)),
            ("1__0", None),
            ("_1", None),
            ("1_", None),
            ("1e1_0", Some(1e10)),
            (".5", Some(0.5)),
            ("1.", Some(1.0)),
            (".", None),
            ("  7  ", Some(7.0)),
            ("1_.5", None),
            ("\u{a0}5", Some(5.0)),
            ("+2.5E-3", Some(0.0025)),
            ("1e", None),
            ("abc", None),
            ("", None),
            ("0x10", None),
            ("187.95", Some(187.95)),
            ("-0", Some(-0.0)),
        ];
        for (raw, expected) in cases {
            assert_eq!(py_float(raw), expected, "{raw:?}");
        }
        assert!(py_float("-nan").unwrap().is_nan());
        assert!(py_float("+NaN").unwrap().is_nan());
    }

    #[test]
    fn float_repr_matches_python_repr() {
        for (x, expected) in [
            (1e16, "1e+16"),
            (1.5e16, "1.5e+16"),
            (1e15, "1000000000000000.0"),
            (123456789012345.6, "123456789012345.6"),
            (0.0001, "0.0001"),
            (0.00001, "1e-05"),
            (-0.0, "-0.0"),
            (1.25e-5, "1.25e-05"),
            (5.0, "5.0"),
            (-2.5e-300, "-2.5e-300"),
            (1e22, "1e+22"),
            (0.1, "0.1"),
            (100.0, "100.0"),
            (1234567890123456.7, "1234567890123456.8"),
            (676421186.0, "676421186.0"),
            (f64::NAN, "nan"),
            (f64::NEG_INFINITY, "-inf"),
        ] {
            assert_eq!(float_repr(x), expected, "{x:e}");
        }
    }
}
