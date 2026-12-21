//! CPython excel dialect: permissive quotes, no escape character, physical newline preservation.
pub const ERROR: &str = "csv.Error: field larger than field limit (131072)";
pub fn parse(text: &str, delimiter: char) -> Result<Vec<Vec<String>>, String> {
    let (rows, error) = parse_partial(text, delimiter);
    match error {
        Some(e) => Err(e),
        None => Ok(rows),
    }
}
pub fn parse_partial(text: &str, delimiter: char) -> (Vec<Vec<String>>, Option<String>) {
    let mut rows = Vec::new();
    let mut row = Vec::new();
    let mut field = String::new();
    let mut count = 0;
    let mut state = 0;
    let mut active = false;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if state != 2 && matches!(c, '\r' | '\n') {
            if active || !row.is_empty() {
                row.push(std::mem::take(&mut field));
            }
            rows.push(std::mem::take(&mut row));
            count = 0;
            state = 0;
            active = false;
            if c == '\r' && chars.peek() == Some(&'\n') {
                chars.next();
            }
            continue;
        }
        active = true;
        if state == 0 && c == '"' {
            state = 2;
            continue;
        }
        if state == 2 && c == '"' {
            state = 3;
            continue;
        }
        if state != 2 && c == delimiter {
            row.push(std::mem::take(&mut field));
            count = 0;
            state = 0;
            continue;
        }
        if state == 3 && c == '"' {
            state = 2;
        } else if state != 2 {
            state = 1;
        }
        field.push(c);
        count += 1;
        if count > 131072 {
            return (rows, Some(ERROR.into()));
        }
    }
    if active || !row.is_empty() {
        row.push(field);
        rows.push(row);
    }
    (rows, None)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn dialect() {
        assert_eq!(
            parse("\r\n\"a\r\nb\"x,\"\"\"\"\r", ',').unwrap(),
            vec![vec![], vec!["a\r\nbx", "\""]]
        );
    }
    #[test]
    fn limit() {
        assert!(parse(&"x".repeat(131073), ',').is_err());
        let (rows, error) = parse_partial(&format!("a,b\n\"{}", "x".repeat(131073)), ',');
        assert_eq!(rows, vec![vec!["a", "b"]]);
        assert_eq!(error.as_deref(), Some(ERROR));
    }
}
