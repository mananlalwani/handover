pub(crate) fn safe_command_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-' || byte == b'_'
        })
}

/// Parse the desktop command allowlist's restricted TOML format.
/// Invalid entries are skipped; file order and duplicate names are preserved.
pub fn parse_custom_commands(text: &str) -> Vec<(String, Vec<String>)> {
    let mut commands = Vec::new();
    let mut current_name: Option<String> = None;
    let mut current_argv: Option<Vec<String>> = None;
    let mut in_command = false;
    let flush = |commands: &mut Vec<(String, Vec<String>)>,
                 name: &mut Option<String>,
                 argv: &mut Option<Vec<String>>| {
        if let (Some(name), Some(argv)) = (name.take(), argv.take())
            && !argv.is_empty()
        {
            commands.push((name, argv));
        }
    };
    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') {
            flush(&mut commands, &mut current_name, &mut current_argv);
            in_command = line == "[[command]]";
            continue;
        }
        if !in_command {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        match key.trim() {
            "name" => {
                if current_name.is_some() {
                    flush(&mut commands, &mut current_name, &mut current_argv);
                }
                let name = unquote_toml(value.trim());
                if safe_command_name(&name) {
                    current_name = Some(name);
                } else {
                    current_name = None;
                    current_argv = None;
                }
            }
            "argv" => {
                let parsed = parse_toml_string_list(value.trim());
                current_argv = (!parsed.is_empty()).then_some(parsed);
            }
            _ => {}
        }
    }
    flush(&mut commands, &mut current_name, &mut current_argv);
    commands
}

fn unquote_toml(value: &str) -> String {
    let value = value.trim();
    if value.len() >= 2
        && value.starts_with('"')
        && value.ends_with('"')
        && !value[1..value.len() - 1].contains('"')
    {
        value[1..value.len() - 1].to_owned()
    } else {
        String::new()
    }
}

fn parse_toml_string_list(value: &str) -> Vec<String> {
    let value = value.trim();
    if !value.starts_with('[') || !value.ends_with(']') {
        return Vec::new();
    }
    let inner = value[1..value.len() - 1].trim();
    if inner.is_empty() {
        return Vec::new();
    }
    let mut items = Vec::new();
    let mut chars = inner.chars().peekable();
    while let Some(&ch) = chars.peek() {
        if ch.is_whitespace() {
            chars.next();
            continue;
        }
        if ch != '"' {
            return Vec::new();
        }
        chars.next();
        let mut item = String::new();
        let mut closed = false;
        while let Some(c) = chars.next() {
            match c {
                '"' => {
                    closed = true;
                    break;
                }
                '\\' => match chars.next() {
                    Some('"') => item.push('"'),
                    Some('\\') => item.push('\\'),
                    _ => return Vec::new(),
                },
                '\0' => return Vec::new(),
                _ => item.push(c),
            }
        }
        if !closed || item.is_empty() || item.len() > 1024 {
            return Vec::new();
        }
        items.push(item);
        while chars.peek().is_some_and(|c| c.is_whitespace()) {
            chars.next();
        }
        match chars.peek() {
            Some(',') => {
                chars.next();
            }
            None => break,
            Some(_) => return Vec::new(),
        }
    }
    items
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_argv_before_name_commas_and_trailing_comma() {
        let text = r#"
[[command]]
argv = ["notify-send", "hello, world",]
name = "greet"
"#;
        assert_eq!(
            parse_custom_commands(text),
            vec![(
                "greet".to_owned(),
                vec!["notify-send".to_owned(), "hello, world".to_owned()]
            )]
        );
    }
}
