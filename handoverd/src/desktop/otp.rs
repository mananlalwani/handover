//! Conservative one-time verification code (OTP/2FA) extraction for desktop
//! notification quick-copy actions. Never logs extracted codes.

const KEYWORDS: &[&str] = &[
    "code",
    "otp",
    "verification",
    "verify",
    "passcode",
    "pin",
    "2fa",
    "mfa",
    "one-time",
    "one time",
    "security",
    "login",
    "log in",
    "sign-in",
    "sign in",
    "authenticate",
    "confirm",
    "token",
];

/// Returns a likely one-time verification code (4–8 digits) when `title` or
/// `body` contains explicit verification context.
pub(crate) fn extract(title: &str, body: &str) -> Option<String> {
    let combined = if title.is_empty() {
        body.to_owned()
    } else if body.is_empty() {
        title.to_owned()
    } else {
        format!("{title}\n{body}")
    };
    let lower = combined.to_ascii_lowercase();
    let has_google_prefix = contains_google_prefix(&lower);
    if !has_google_prefix && !KEYWORDS.iter().any(|kw| contains_word(&lower, kw)) {
        return None;
    }

    // Prefer explicit Google `G-XXXXXX` format first.
    if let Some(code) = find_google_code(&combined) {
        return Some(code);
    }
    // Then hyphenated 3-3 or 4-4 codes like `123-456` / `1234-5678`.
    if let Some(code) = find_split_code(&combined) {
        return Some(code);
    }
    // Finally standalone 4–8 digit runs (preferring 6 digits over 4/5/7/8).
    find_numeric_code(&combined)
}

fn contains_google_prefix(lower: &str) -> bool {
    let bytes = lower.as_bytes();
    for i in 0..bytes.len() {
        if bytes[i] == b'g'
            && i + 7 < bytes.len()
            && bytes[i + 1] == b'-'
            && (i == 0 || !bytes[i - 1].is_ascii_alphanumeric())
            && bytes[i + 2..i + 8].iter().all(u8::is_ascii_digit)
            && (i + 8 == bytes.len() || !bytes[i + 8].is_ascii_alphanumeric())
        {
            return true;
        }
    }
    false
}

fn contains_word(haystack: &str, needle: &str) -> bool {
    let bytes = haystack.as_bytes();
    let mut start = 0;
    while let Some(pos) = haystack[start..].find(needle) {
        let abs = start + pos;
        let end = abs + needle.len();
        let before_ok = abs == 0 || !bytes[abs - 1].is_ascii_alphanumeric();
        let after_ok = end == bytes.len() || !bytes[end].is_ascii_alphanumeric();
        if before_ok && after_ok {
            return true;
        }
        start = abs + 1;
    }
    false
}

fn find_google_code(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    for i in 0..bytes.len() {
        if matches!(bytes[i], b'G' | b'g')
            && i + 7 < bytes.len()
            && bytes[i + 1] == b'-'
            && (i == 0 || !bytes[i - 1].is_ascii_alphanumeric())
            && bytes[i + 2..i + 8].iter().all(u8::is_ascii_digit)
            && (i + 8 == bytes.len() || !bytes[i + 8].is_ascii_alphanumeric())
        {
            return Some(text[i + 2..i + 8].to_owned());
        }
    }
    None
}

fn find_split_code(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    for group in [3usize, 4usize] {
        let total = group * 2 + 1;
        if bytes.len() < total {
            continue;
        }
        for i in 0..=bytes.len() - total {
            let before_ok = i == 0
                || (!bytes[i - 1].is_ascii_alphanumeric()
                    && !matches!(bytes[i - 1], b'+' | b'-' | b'/' | b'$' | b'('));
            let after_ok = i + total == bytes.len()
                || (!bytes[i + total].is_ascii_alphanumeric()
                    && !matches!(bytes[i + total], b'-' | b'/' | b'.'));
            if before_ok
                && after_ok
                && bytes[i + group] == b'-'
                && bytes[i..i + group].iter().all(u8::is_ascii_digit)
                && bytes[i + group + 1..i + total]
                    .iter()
                    .all(u8::is_ascii_digit)
            {
                let mut code = String::with_capacity(group * 2);
                code.push_str(&text[i..i + group]);
                code.push_str(&text[i + group + 1..i + total]);
                return Some(code);
            }
        }
    }
    None
}

fn find_numeric_code(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut best: Option<(u8, String)> = None;
    let mut i = 0;
    while i < bytes.len() {
        if !bytes[i].is_ascii_digit() {
            i += 1;
            continue;
        }
        let start = i;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
        let len = i - start;
        if !(4..=8).contains(&len) {
            continue;
        }
        let before = start.checked_sub(1).map(|idx| bytes[idx]);
        let after = bytes.get(i).copied();
        if before.is_some_and(|b| {
            b.is_ascii_alphanumeric() || matches!(b, b'+' | b'$' | b'/' | b'-' | b'.' | b'#')
        }) {
            continue;
        }
        if after.is_some_and(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-')) {
            continue;
        }
        let token = &text[start..i];
        // Skip likely calendar years when 4 digits.
        if len == 4
            && let Ok(year) = token.parse::<u32>()
            && (1900..=2099).contains(&year)
        {
            continue;
        }
        // Prefer 6-digit codes, then 5/7/8, then 4.
        let priority = match len {
            6 => 3,
            5 | 7 | 8 => 2,
            _ => 1,
        };
        if best.as_ref().is_none_or(|(p, _)| priority > *p) {
            best = Some((priority, token.to_owned()));
        }
    }
    best.map(|(_, code)| code)
}

#[cfg(test)]
mod tests {
    use super::extract;

    #[test]
    fn extracts_common_otp_formats() {
        assert_eq!(
            extract("Google", "G-482910 is your Google verification code."),
            Some("482910".into())
        );
        assert_eq!(
            extract("GitHub", "Your login verification code is 918273."),
            Some("918273".into())
        );
        assert_eq!(
            extract("Bank", "Use 123-456 as your one-time passcode."),
            Some("123456".into())
        );
        assert_eq!(
            extract("Sign in", "Your 2FA code: 8472"),
            Some("8472".into())
        );
        assert_eq!(
            extract("Security", "Enter 4455-6677 to confirm."),
            Some("44556677".into())
        );
    }

    #[test]
    fn ignores_non_otp_numbers() {
        assert_eq!(extract("Alex", "Meet me at 1234 Main St at 6pm"), None);
        assert_eq!(
            extract("Bank", "Your verification fee is $1234 in 2026."),
            None
        );
        assert_eq!(extract("Support", "Call +1 555-0100 for login help."), None);
    }
}
