//! Where a key of a JSON dictionary is written: `cart.title`, nested or with the dots in its name.

/// The line of each key by its full path, with dots.
pub fn line_of(text: &str, key: &str) -> Option<u32> {
    let mut line = 1;
    // The path of each open object or list, and the key whose value comes next.
    let mut open: Vec<String> = Vec::new();
    let mut path = String::new();
    let mut last: Option<(String, u32)> = None;
    let mut chars = text.char_indices();
    while let Some((i, c)) = chars.next() {
        match c {
            '\n' => line += 1,
            '"' => {
                // A string cannot hold a line break.
                let end = loop {
                    match chars.next()? {
                        (_, '\\') => {
                            chars.next();
                        }
                        (e, '"') => break e,
                        _ => {}
                    }
                };
                let word: String = serde_json::from_str(&text[i..=end]).ok()?;
                last = Some((word, line));
            }
            ':' => {
                let (word, at) = last.take()?;
                let parent = open.last().map_or("", String::as_str);
                path = if parent.is_empty() { word } else { format!("{parent}.{word}") };
                if path == key {
                    return Some(at);
                }
            }
            // An entry of a list has no key: nothing in it is one either.
            '{' | '[' if path.is_empty() && !open.is_empty() => open.push("[]".into()),
            '{' | '[' => open.push(std::mem::take(&mut path)),
            '}' | ']' => {
                open.pop();
            }
            ',' => path.clear(),
            _ => {}
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::line_of;

    #[test]
    fn a_key_by_its_whole_path() {
        let d = "{\n  \"cart\": {\n    \"title\": \"a: {\\\"b\\\"\",\n    \"list\": [\"x\", { \"title\": \"y\" }],\n    \"end\": \"z\"\n  },\n  \"title\": \"t\",\n  \"about\": {\n    \"title\": \"u\"\n  },\n  \"help.title\": \"v\"\n}\n";
        let at = |k: &str| line_of(d, k);
        assert_eq!([at("cart.title"), at("cart.end"), at("title"), at("about.title"), at("help.title")], [Some(3), Some(5), Some(7), Some(9), Some(11)]);
        assert_eq!((at("help"), at("cart.gone")), (None, None));
    }
}
