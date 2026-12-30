//! Formats JSON for reading without changing any value in it.

use serde::de::IgnoredAny;

/// Indents JSON objects and arrays. Returns `None` for anything else.
///
/// This only moves whitespace, so key order and large numbers stay exactly as they were.
pub fn pretty(text: &str) -> Option<String> {
    if !text.trim_start().starts_with(['{', '['])
        || serde_json::from_str::<IgnoredAny>(text).is_err()
    {
        return None;
    }
    let mut out = String::with_capacity(text.len() * 2);
    let mut depth = 0;
    let (mut in_string, mut escaped) = (false, false);
    let mut chars = text.chars().peekable();
    let new_line = |out: &mut String, depth: usize| {
        out.push('\n');
        out.push_str(&"  ".repeat(depth));
    };
    while let Some(c) = chars.next() {
        if in_string {
            out.push(c);
            in_string = escaped || c != '"';
            escaped = !escaped && c == '\\';
            continue;
        }
        match c {
            '"' => {
                in_string = true;
                out.push(c);
            }
            '{' | '[' => {
                out.push(c);
                while chars.next_if(|c| c.is_whitespace()).is_some() {}
                if let Some(end) = chars.next_if(|c| matches!(c, '}' | ']')) {
                    out.push(end);
                } else {
                    depth += 1;
                    new_line(&mut out, depth);
                }
            }
            '}' | ']' => {
                depth -= 1;
                new_line(&mut out, depth);
                out.push(c);
            }
            ',' => {
                out.push(c);
                new_line(&mut out, depth);
            }
            ':' => out.push_str(": "),
            c if c.is_whitespace() => {}
            c => out.push(c),
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn formatting_keeps_every_value() {
        let text = r#"{"b":[1, 12345678901234567890.10,{}],"a":"x,\"{: y","c":[ ]}"#;
        let expected = r#"{
  "b": [
    1,
    12345678901234567890.10,
    {}
  ],
  "a": "x,\"{: y",
  "c": []
}"#;
        assert_eq!(pretty(text).unwrap(), expected);
        for other in ["42", "\"text\"", "{broken", "[1] trailing"] {
            assert_eq!(pretty(other), None, "{other}");
        }
    }
}
