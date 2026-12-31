//! Arguments sent as one SQF array, such as `["info", "a, b"]`.
//!
//! arma-rs splits tuples at every comma and counts every bracket, also
//! inside strings, so a text with a comma or a bracket fails to parse and
//! the command does nothing. Here strings are kept whole; everything else
//! is read as before.

use arma_rs::{FromArma, FromArmaError, Value};

/// A tuple read from an SQF array whose strings may hold commas, quotes
/// or brackets.
pub trait FromArmaArgs: Sized {
    fn from_arma_args(data: String) -> Result<Self, FromArmaError>;
}

macro_rules! impl_from_arma_args {
    ($($n:literal: $($t:ident)+;)+) => {$(
        impl<$($t: FromArma),+> FromArmaArgs for ($($t,)+) {
            fn from_arma_args(data: String) -> Result<Self, FromArmaError> {
                let mut parts = split(&data, $n)?.into_iter();
                Ok(($($t::from_arma(parts.next().unwrap_or_default())?,)+))
            }
        }
    )+};
}

impl_from_arma_args! {
    2: A B;
    3: A B C;
    4: A B C D;
    5: A B C D E;
    7: A B C D E F G;
    8: A B C D E F G H;
    9: A B C D E F G H I;
    10: A B C D E F G H I J;
    12: A B C D E F G H I J K L;
    14: A B C D E F G H I J K L M N;
    20: A B C D E F G H I J K L M N O P Q R S T;
    26: A B C D E F G H I J K L M N O P Q R S T U V W X Y Z;
}

/// The elements of an SQF array, `expected` of them: a string as sent (in
/// quotes, inner quotes doubled), anything else as arma-rs reads it.
fn split(data: &str, expected: usize) -> Result<Vec<String>, FromArmaError> {
    let inner = data
        .strip_prefix('[')
        .ok_or(FromArmaError::MissingBracket(true))?
        .strip_suffix(']')
        .ok_or(FromArmaError::MissingBracket(false))?;
    let mut parts = Vec::new();
    let mut part = String::new();
    let mut depth = 0i32;
    let mut quoted = false;
    for c in inner.chars() {
        match c {
            // A doubled quote inside a string toggles twice.
            '"' => quoted = !quoted,
            '[' if !quoted => depth += 1,
            ']' if !quoted => depth -= 1,
            ',' if !quoted && depth == 0 => {
                parts.push(element(&part)?);
                part.clear();
                continue;
            }
            _ => {}
        }
        part.push(c);
    }
    if !part.trim().is_empty() {
        parts.push(element(&part)?);
    }
    if parts.len() != expected {
        return Err(FromArmaError::InvalidLength { expected, actual: parts.len() });
    }
    Ok(parts)
}

fn element(raw: &str) -> Result<String, FromArmaError> {
    let raw = raw.trim();
    if raw.starts_with('"') {
        return Ok(raw.to_string());
    }
    Value::from_arma(raw.to_string()).map(|value| value.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pair(data: &str) -> Result<(String, String), FromArmaError> {
        FromArmaArgs::from_arma_args(data.to_string())
    }

    /// Texts with commas, quotes, brackets, accents or nothing at all come
    /// through whole; arma-rs itself fails on the first three.
    #[test]
    fn strings_keep_commas_quotes_and_brackets() {
        let cases = [
            (r#"["info","UAV disconnected, camera stream stopped"]"#, "UAV disconnected, camera stream stopped"),
            (r#"["info","say ""hi"", then [go]"]"#, r#"say "hi", then [go]"#),
            (r#"["info","sources [""driver"",""turret""]: OK"]"#, r#"sources ["driver","turret"]: OK"#),
            (r#"["info","a ] b [ c"]"#, "a ] b [ c"),
            (r#"[ "info" , "ação, câmera" ]"#, "ação, câmera"),
            (r#"["info",""]"#, ""),
        ];
        for (data, message) in cases {
            assert_eq!(pair(data).unwrap(), ("info".to_string(), message.to_string()), "{data}");
        }
        assert!(<(String, String)>::from_arma(cases[0].0.to_string()).is_err());
    }

    /// Numbers, booleans and arrays are read as arma-rs reads them.
    #[test]
    fn other_values_are_read_as_before() {
        let (a, b, c, d): (i64, f32, bool, Vec<f64>) =
            FromArmaArgs::from_arma_args("[1.7e+09,-0.5,true,[1,2,3]]".to_string()).unwrap();
        assert_eq!((a, b, c, d), (1_700_000_000, -0.5, true, vec![1.0, 2.0, 3.0]));
        // The tactical graphic is the only twelve-element payload.
        let twelve: (u8, u8, u8, u8, u8, u8, u8, u8, u8, u8, u8, String) =
            FromArmaArgs::from_arma_args(r#"[1,2,3,4,5,6,7,8,9,10,11,"a, b"]"#.to_string()).unwrap();
        assert_eq!((twelve.10, twelve.11.as_str()), (11, "a, b"));
    }

    #[test]
    fn wrong_shapes_are_errors() {
        assert_eq!(pair(r#""info","x"]"#), Err(FromArmaError::MissingBracket(true)));
        assert_eq!(pair(r#"["info","x""#), Err(FromArmaError::MissingBracket(false)));
        assert_eq!(pair(r#"["info"]"#), Err(FromArmaError::InvalidLength { expected: 2, actual: 1 }));
        // Nothing after the last comma is no element, as in arma-rs.
        assert_eq!(pair("[]"), Err(FromArmaError::InvalidLength { expected: 2, actual: 0 }));
        assert_eq!(pair(r#"["a","b", ]"#).unwrap(), ("a".to_string(), "b".to_string()));
        assert_eq!(pair(r#"["a","b","c"]"#), Err(FromArmaError::InvalidLength { expected: 2, actual: 3 }));
        assert!(<(String, i32)>::from_arma_args(r#"["a",x]"#.to_string()).is_err());
        assert!(<(i32, String)>::from_arma_args(r#"[tru,"a"]"#.to_string()).is_err());
    }
}
