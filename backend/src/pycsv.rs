//! Python-compatible CSV text handling for the upload routes: `bytes.decode("utf-8-sig")` with
//! CPython's error message, a tokenizer that follows CPython's `csv` module or pandas' C parser,
//! and `repr(str)` for messages that quote user text.

/// `content.decode("utf-8-sig")`: drops one leading BOM; on invalid UTF-8 returns the
/// `UnicodeDecodeError` message, with positions counted after the BOM as CPython does.
pub fn decode_utf8_sig(bytes: &[u8]) -> Result<String, String> {
    let body = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
    match std::str::from_utf8(body) {
        Ok(text) => Ok(text.to_string()),
        Err(err) => {
            let start = err.valid_up_to();
            let (len, reason) = match err.error_len() {
                None => (body.len() - start, "unexpected end of data"),
                Some(1) if !matches!(body[start], 0xc2..=0xf4) => (1, "invalid start byte"),
                Some(n) => (n, "invalid continuation byte"),
            };
            Err(if len == 1 {
                format!(
                    "'utf-8' codec can't decode byte 0x{:02x} in position {start}: {reason}",
                    body[start]
                )
            } else {
                format!(
                    "'utf-8' codec can't decode bytes in position {start}-{}: {reason}",
                    start + len - 1
                )
            })
        }
    }
}

/// `bytes.decode("latin-1")`: every byte is the code point of the same value.
pub fn decode_latin1(bytes: &[u8]) -> String {
    bytes.iter().map(|&b| char::from(b)).collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dialect {
    /// CPython's `csv.reader` (excel dialect, `strict=False`) over `io.StringIO(text)`.
    PythonCsv,
    /// pandas' C parser with default options, over text whose line endings are already `\n`.
    Pandas,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Record {
    /// 0-based count of record-ending newlines (blank lines included) before this record, which
    /// is how pandas numbers rows in its error messages.
    pub line: usize,
    pub fields: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TokenizeError {
    /// pandas: a quoted field still open at the end of the text.
    EofInString { row: usize },
    /// CPython `csv`: a bare `\r` inside a line.
    NewlineInUnquotedField,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    StartRecord,
    StartField,
    InField,
    InQuotedField,
    QuoteInQuotedField,
}

/// Splits `text` into records, returning the records read before any error. Both dialects share
/// quoting (`"` with `""` as an escaped quote; a quote inside an unquoted field is literal; text
/// after a closing quote is appended). An empty line is a record with no fields in `PythonCsv`;
/// `Pandas` drops empty and whitespace-only lines. A trailing open quote is an error in `Pandas`
/// and closes the field in `PythonCsv`.
pub fn tokenize(text: &str, dialect: Dialect) -> (Vec<Record>, Option<TokenizeError>) {
    let mut records = Vec::new();
    let error = tokenize_into(text, dialect, &mut records).err();
    (records, error)
}

fn tokenize_into(
    text: &str,
    dialect: Dialect,
    records: &mut Vec<Record>,
) -> Result<(), TokenizeError> {
    let chars: Vec<char> = text.chars().collect();
    let mut fields: Vec<String> = Vec::new();
    let mut field = String::new();
    let mut state = State::StartRecord;
    let mut line = 0;
    let mut record_line = 0;
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        match state {
            State::StartRecord => {
                record_line = line;
                if dialect == Dialect::Pandas {
                    let mut j = i;
                    while j < chars.len() && (chars[j] == ' ' || chars[j] == '\t') {
                        j += 1;
                    }
                    if j == chars.len() {
                        break;
                    }
                    if chars[j] == '\n' {
                        line += 1;
                        i = j + 1;
                        continue;
                    }
                }
                if c == '\n' || c == '\r' {
                    i = end_line(&chars, i, dialect)?;
                    line += 1;
                    records.push(Record {
                        line: record_line,
                        fields: Vec::new(),
                    });
                    continue;
                }
                state = State::StartField;
                continue;
            }
            State::StartField => match c {
                '"' => state = State::InQuotedField,
                ',' => fields.push(String::new()),
                '\n' | '\r' => {
                    fields.push(String::new());
                    records.push(Record {
                        line: record_line,
                        fields: std::mem::take(&mut fields),
                    });
                    i = end_line(&chars, i, dialect)?;
                    line += 1;
                    state = State::StartRecord;
                    continue;
                }
                _ => {
                    field.push(c);
                    state = State::InField;
                }
            },
            State::InField | State::QuoteInQuotedField if c == ',' => {
                fields.push(std::mem::take(&mut field));
                state = State::StartField;
            }
            State::InField | State::QuoteInQuotedField if c == '\n' || c == '\r' => {
                fields.push(std::mem::take(&mut field));
                records.push(Record {
                    line: record_line,
                    fields: std::mem::take(&mut fields),
                });
                i = end_line(&chars, i, dialect)?;
                line += 1;
                state = State::StartRecord;
                continue;
            }
            State::InField => field.push(c),
            State::InQuotedField => {
                if c == '"' {
                    state = State::QuoteInQuotedField;
                } else {
                    field.push(c);
                }
            }
            State::QuoteInQuotedField => {
                field.push(c);
                state = if c == '"' {
                    State::InQuotedField
                } else {
                    State::InField
                };
            }
        }
        i += 1;
    }
    match state {
        State::StartRecord => {}
        State::InQuotedField if dialect == Dialect::Pandas => {
            return Err(TokenizeError::EofInString { row: record_line });
        }
        _ => {
            fields.push(field);
            records.push(Record {
                line: record_line,
                fields,
            });
        }
    }
    Ok(())
}

/// Consumes the line ending at `chars[i]` and returns the index after it. CPython's `csv`
/// accepts `\r` only directly before `\n` (or another `\r`, or the end of the text).
fn end_line(chars: &[char], mut i: usize, dialect: Dialect) -> Result<usize, TokenizeError> {
    if chars[i] == '\n' {
        return Ok(i + 1);
    }
    while i < chars.len() && chars[i] == '\r' {
        i += 1;
    }
    match chars.get(i) {
        Some('\n') => Ok(i + 1),
        None => Ok(i),
        Some(_) if dialect == Dialect::Pandas => Ok(i),
        Some(_) => Err(TokenizeError::NewlineInUnquotedField),
    }
}

/// The value `csv.DictReader` gives for `key`: the last column with that header, or nothing
/// when the row is shorter than that column (`restval`).
pub fn dict_value<'a>(header: &[String], row: &'a [String], key: &str) -> Option<&'a str> {
    let column = header.iter().rposition(|h| h == key)?;
    row.get(column).map(String::as_str)
}

/// Python's `repr(str)`: single quotes unless the text has a `'` and no `"`; backslash, the
/// quote, `\t`, `\n`, `\r` and non-printable characters escaped. Non-printable here means the
/// C0/C1 controls, separators other than the space, format characters and private use; other
/// non-ASCII characters are kept as Python keeps them.
pub fn str_repr(text: &str) -> String {
    let quote = if text.contains('\'') && !text.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut out = String::with_capacity(text.len() + 2);
    out.push(quote);
    for c in text.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            c if c == quote => {
                out.push('\\');
                out.push(c);
            }
            c if is_printable(c) => out.push(c),
            c if (c as u32) < 0x100 => out.push_str(&format!("\\x{:02x}", c as u32)),
            c if (c as u32) < 0x10000 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push_str(&format!("\\U{:08x}", c as u32)),
        }
    }
    out.push(quote);
    out
}

fn is_printable(c: char) -> bool {
    let cp = c as u32;
    !(cp < 0x20
        || (0x7f..=0xa0).contains(&cp)
        || cp == 0xad
        || cp == 0x1680
        || (0x2000..=0x200f).contains(&cp)
        || (0x2028..=0x202f).contains(&cp)
        || (0x205f..=0x2064).contains(&cp)
        || cp == 0x3000
        || cp == 0xfeff
        || (0xe000..=0xf8ff).contains(&cp))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fields(text: &str, dialect: Dialect) -> Vec<Vec<String>> {
        let (records, error) = tokenize(text, dialect);
        assert_eq!(error, None);
        records.into_iter().map(|r| r.fields).collect()
    }

    fn rows(raw: &[&[&str]]) -> Vec<Vec<String>> {
        raw.iter()
            .map(|r| r.iter().map(|f| f.to_string()).collect())
            .collect()
    }

    // Expected values from CPython 3.14 `list(csv.reader(io.StringIO(text)))`.

    #[test]
    fn python_csv_matches_cpython() {
        let py = Dialect::PythonCsv;
        assert_eq!(
            fields("a,b\r\nc,d\r\n", py),
            rows(&[&["a", "b"], &["c", "d"]])
        );
        assert_eq!(fields("\"x\"y,z\n", py), rows(&[&["xy", "z"]]));
        assert_eq!(fields("a,\"b\nc\",d\n", py), rows(&[&["a", "b\nc", "d"]]));
        assert_eq!(
            fields("a,\"unterminated\n", py),
            rows(&[&["a", "unterminated\n"]])
        );
        assert_eq!(fields(" \"q\",x\n", py), rows(&[&[" \"q\"", "x"]]));
        assert_eq!(fields("a,b,\n", py), rows(&[&["a", "b", ""]]));
        assert_eq!(fields("\n\na\n", py), rows(&[&[], &[], &["a"]]));
        assert_eq!(fields("\"\"\n", py), rows(&[&[""]]));
        assert_eq!(fields("a\r\r\nb\n", py), rows(&[&["a"], &["b"]]));
        assert_eq!(fields("a,b", py), rows(&[&["a", "b"]]));
        assert_eq!(fields("  \n", py), rows(&[&["  "]]));
        assert_eq!(
            tokenize("a,b\rc,d\n", py).1,
            Some(TokenizeError::NewlineInUnquotedField)
        );
    }

    // Expected values from pandas 3.0.2 `read_csv` (records before type inference).

    #[test]
    fn pandas_skips_blank_lines_but_counts_them() {
        let (records, _) = tokenize("a,b\n\n  \n1,2\n\t\n4,5,6\n", Dialect::Pandas);
        let lines: Vec<usize> = records.iter().map(|r| r.line).collect();
        assert_eq!(lines, vec![0, 3, 5]);
        assert_eq!(records[2].fields, vec!["4", "5", "6"]);
    }

    #[test]
    fn pandas_keeps_quoting_rules_and_leading_spaces() {
        assert_eq!(
            fields(
                "a,b\n  x,1\n\" \",2\n\"\",3\n\"A\"\"B\",ab\"c\n\"q\"r,\n",
                Dialect::Pandas
            ),
            rows(&[
                &["a", "b"],
                &["  x", "1"],
                &[" ", "2"],
                &["", "3"],
                &["A\"B", "ab\"c"],
                &["qr", ""],
            ])
        );
    }

    #[test]
    fn pandas_quoted_newlines_do_not_advance_the_line() {
        let (records, _) = tokenize("a,b\n\"1\n2\",3\n4,5,6\n", Dialect::Pandas);
        assert_eq!(records[2].line, 2);
        assert_eq!(records[1].fields, vec!["1\n2", "3"]);
    }

    #[test]
    fn pandas_open_quote_at_end_is_an_error_at_the_record_row() {
        for (text, row) in [
            ("a,b,c\n1,\"2,3\n", 1),
            ("a,b\n1,\"x\ny\",\"z\n", 1),
            ("a,b\n\n\n1,\"z\n", 3),
            ("a,b,c\n1,2,3\n4,5,6\n7,\"8\n9,10\n", 3),
        ] {
            assert_eq!(
                tokenize(text, Dialect::Pandas).1,
                Some(TokenizeError::EofInString { row }),
                "{text:?}"
            );
        }
    }

    #[test]
    fn decode_reports_cpython_messages() {
        assert_eq!(decode_utf8_sig(b"\xef\xbb\xbfa,b").unwrap(), "a,b");
        assert_eq!(
            decode_utf8_sig(b"\xef\xbb\xbf\xef\xbb\xbfa").unwrap(),
            "\u{feff}a"
        );
        for (bytes, message) in [
            (
                &b"a,b\n1,\xff2\n"[..],
                "'utf-8' codec can't decode byte 0xff in position 6: invalid start byte",
            ),
            (
                &b"a,b\n1,\xe2\x82\n"[..],
                "'utf-8' codec can't decode bytes in position 6-7: invalid continuation byte",
            ),
            (
                &b"a,b\n1,\xe2\x41x\n"[..],
                "'utf-8' codec can't decode byte 0xe2 in position 6: invalid continuation byte",
            ),
            (
                &b"\xef\xbb\xbfab\xe2\x82"[..],
                "'utf-8' codec can't decode bytes in position 2-3: unexpected end of data",
            ),
            (
                &b"ab\xc0\xaf"[..],
                "'utf-8' codec can't decode byte 0xc0 in position 2: invalid start byte",
            ),
        ] {
            assert_eq!(decode_utf8_sig(bytes).unwrap_err(), message);
        }
        assert_eq!(decode_latin1(b"a\xe9\xa3"), "a\u{e9}\u{a3}");
    }

    #[test]
    fn str_repr_matches_python_repr() {
        for (text, expected) in [
            ("abc", "'abc'"),
            ("a'b", "\"a'b\""),
            ("a\"b", "'a\"b'"),
            ("a'\"b", "'a\\'\"b'"),
            (
                "x\u{a0}y\u{ad}y\u{7f}\u{80}\u{feff}é€\t\\",
                "'x\\xa0y\\xady\\x7f\\x80\\ufeffé€\\t\\\\'",
            ),
            ("\u{2028}\u{200b}\u{e000}😀", "'\\u2028\\u200b\\ue000😀'"),
            ("₹5", "'₹5'"),
        ] {
            assert_eq!(str_repr(text), expected, "{text:?}");
        }
    }
}
