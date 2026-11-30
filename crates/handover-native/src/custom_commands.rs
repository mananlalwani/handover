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
    let mut current: Option<(String, Vec<String>)> = None;
    let mut in_command = false;
    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') {
            if let Some((name, argv)) = current.take()
                && !argv.is_empty()
            {
                commands.push((name, argv));
            }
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
                if let Some((name, argv)) = current.take()
                    && !argv.is_empty()
                {
                    commands.push((name, argv));
                }
                let name = unquote_toml(value.trim());
                if safe_command_name(&name) {
                    current = Some((name, Vec::new()));
                }
            }
            "argv" => {
                if let Some((_, argv)) = current.as_mut() {
                    *argv = parse_toml_string_list(value.trim());
                }
            }
            _ => {}
        }
    }
    if let Some((name, argv)) = current.take()
        && !argv.is_empty()
    {
        commands.push((name, argv));
    }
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
    let inner = &value[1..value.len() - 1];
    let mut items = Vec::new();
    for part in inner.split(',') {
        let item = unquote_toml(part);
        if item.is_empty() || item.len() > 1024 || item.contains('\0') {
            return Vec::new();
        }
        items.push(item);
    }
    items
}
