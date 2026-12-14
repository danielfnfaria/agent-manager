//! Zero-dependency secret redaction for passive hook checkpoints and tool traces.

/// Redacts common secret patterns (private keys, URL credentials, Bearer/Basic
/// auth tokens, API key prefixes, JWTs, and sensitive key-value pairs) with
/// zero external regex dependencies.
pub fn redact_sensitive(raw: &str) -> String {
    let s = redact_pem_blocks(raw);
    let s = redact_url_credentials(&s);
    let s = redact_auth_headers(&s);
    let s = redact_known_token_prefixes(&s);
    redact_sensitive_key_values(&s)
}

fn push_next_char(raw: &str, i: &mut usize, out: &mut String) -> bool {
    let Some(ch) = raw[*i..].chars().next() else {
        return false;
    };
    out.push(ch);
    *i += ch.len_utf8();
    true
}

fn redact_pem_blocks(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(begin_pos) = rest.find("-----BEGIN ") {
        let after_begin = &rest[begin_pos..];
        let Some(header_end) = after_begin.find("-----") else {
            break;
        };
        let header_line_end = after_begin[header_end + 5..]
            .find("-----")
            .map(|p| header_end + 5 + p + 5);
        let Some(hdr_end) = header_line_end else {
            break;
        };
        let header = &after_begin[..hdr_end];
        if !header.contains("PRIVATE KEY") {
            out.push_str(&rest[..begin_pos + hdr_end]);
            rest = &rest[begin_pos + hdr_end..];
            continue;
        }
        out.push_str(&rest[..begin_pos]);
        out.push_str("[REDACTED_PRIVATE_KEY]");
        if let Some(end_marker) = after_begin[hdr_end..].find("-----END ") {
            let tail = &after_begin[hdr_end + end_marker + 9..];
            if let Some(close) = tail.find("-----") {
                rest = &tail[close + 5..];
            } else {
                rest = "";
            }
        } else {
            rest = "";
        }
    }
    out.push_str(rest);
    out
}

fn redact_url_credentials(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(scheme_pos) = rest.find("://") {
        let auth_start = scheme_pos + 3;
        out.push_str(&rest[..auth_start]);
        let after = &rest[auth_start..];
        let auth_end = after
            .find(|c: char| c.is_whitespace() || matches!(c, '/' | '?' | '#' | '"' | '\'' | ')'))
            .unwrap_or(after.len());
        let authority = &after[..auth_end];
        if let Some(at_pos) = authority.rfind('@') {
            let userinfo = &authority[..at_pos];
            if userinfo.contains(':') && !userinfo.starts_with('[') {
                out.push_str("[REDACTED]");
                out.push_str(&authority[at_pos..]);
            } else {
                out.push_str(authority);
            }
        } else {
            out.push_str(authority);
        }
        rest = &after[auth_end..];
    }
    out.push_str(rest);
    out
}

fn redact_auth_headers(raw: &str) -> String {
    let lower = raw.to_ascii_lowercase();
    let bytes = raw.as_bytes();
    let lower_bytes = lower.as_bytes();
    let mut out = String::with_capacity(raw.len());
    let mut i = 0;

    while i < bytes.len() {
        let boundary = i == 0 || !bytes[i - 1].is_ascii_alphanumeric();
        let matched = if boundary && lower_bytes[i..].starts_with(b"bearer ") {
            Some(7usize)
        } else if boundary && lower_bytes[i..].starts_with(b"basic ") {
            Some(6usize)
        } else {
            None
        };

        if let Some(prefix_len) = matched {
            let tok_start = i + prefix_len;
            let mut tok_end = tok_start;
            while tok_end < bytes.len() && is_token_byte(bytes[tok_end]) {
                tok_end += 1;
            }
            if tok_end - tok_start >= 6 && &raw[tok_start..tok_end] != "[REDACTED]" {
                out.push_str(&raw[i..tok_start]);
                out.push_str("[REDACTED]");
                i = tok_end;
                continue;
            }
        }

        if !push_next_char(raw, &mut i, &mut out) {
            break;
        }
    }
    out
}

fn redact_known_token_prefixes(raw: &str) -> String {
    const PREFIXES: &[(&str, usize)] = &[
        ("github_pat_", 10),
        ("sk-ant-", 12),
        ("sk-proj-", 12),
        ("ghp_", 12),
        ("gho_", 12),
        ("ghu_", 12),
        ("ghs_", 12),
        ("ghr_", 12),
        ("xoxb-", 10),
        ("xoxp-", 10),
        ("xoxa-", 10),
        ("xoxr-", 10),
        ("xoxs-", 10),
        ("glpat-", 10),
        ("AIza", 16),
        ("AKIA", 12),
        ("ASIA", 12),
        ("npm_", 12),
        ("hf_", 12),
        ("pypi-", 12),
        ("sk-", 16),
    ];

    let bytes = raw.as_bytes();
    let mut out = String::with_capacity(raw.len());
    let mut i = 0;

    while i < bytes.len() {
        let boundary = i == 0 || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_');
        if boundary {
            if let Some((replacement, end)) = match_known_token(raw, bytes, i, PREFIXES) {
                out.push_str(replacement);
                i = end;
                continue;
            }
        }

        if !push_next_char(raw, &mut i, &mut out) {
            break;
        }
    }
    out
}

fn match_known_token(
    raw: &str,
    bytes: &[u8],
    i: usize,
    prefixes: &[(&str, usize)],
) -> Option<(&'static str, usize)> {
    // JWT check (`eyJ... . ... . ...`)
    if raw[i..].starts_with("eyJ") {
        let mut end = i;
        while end < bytes.len() && is_token_byte(bytes[end]) {
            end += 1;
        }
        let candidate = &raw[i..end];
        if candidate.len() >= 24 && candidate.matches('.').count() == 2 {
            return Some(("[REDACTED_JWT]", end));
        }
    }

    for &(prefix, min_suffix) in prefixes {
        if raw[i..].starts_with(prefix) {
            let mut end = i + prefix.len();
            while end < bytes.len() && is_token_byte(bytes[end]) {
                end += 1;
            }
            if end - (i + prefix.len()) >= min_suffix {
                return Some(("[REDACTED]", end));
            }
        }
    }
    None
}

fn redact_sensitive_key_values(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = String::with_capacity(raw.len());
    let mut i = 0;

    while i < bytes.len() {
        if bytes[i].is_ascii_alphabetic() || bytes[i] == b'_' {
            let key_start = i;
            let mut key_end = i;
            while key_end < bytes.len()
                && (bytes[key_end].is_ascii_alphanumeric()
                    || bytes[key_end] == b'_'
                    || bytes[key_end] == b'-')
            {
                key_end += 1;
            }
            let key = &raw[key_start..key_end];
            if is_sensitive_key(key) {
                if let Some(next_i) =
                    try_redact_sensitive_assignment(raw, bytes, key_start, key_end, &mut out)
                {
                    i = next_i;
                    continue;
                }
            }
            out.push_str(key);
            i = key_end;
            continue;
        }

        if !push_next_char(raw, &mut i, &mut out) {
            break;
        }
    }
    out
}

fn try_redact_sensitive_assignment(
    raw: &str,
    bytes: &[u8],
    key_start: usize,
    key_end: usize,
    out: &mut String,
) -> Option<usize> {
    let mut j = key_end;
    if j < bytes.len() && (bytes[j] == b'"' || bytes[j] == b'\'') {
        j += 1;
    }
    while j < bytes.len() && bytes[j] == b' ' {
        j += 1;
    }
    if j >= bytes.len() || (bytes[j] != b'=' && bytes[j] != b':') {
        return None;
    }
    j += 1;
    while j < bytes.len() && bytes[j] == b' ' {
        j += 1;
    }
    if j >= bytes.len() {
        return None;
    }

    if bytes[j] == b'"' || bytes[j] == b'\'' {
        let quote = bytes[j];
        let val_start = j + 1;
        let mut val_end = val_start;
        while val_end < bytes.len() && bytes[val_end] != quote {
            if bytes[val_end] == b'\\' && val_end + 1 < bytes.len() {
                val_end += 2;
            } else {
                val_end += 1;
            }
        }
        let val = &raw[val_start..val_end];
        if !should_redact_value(val) {
            return None;
        }
        out.push_str(&raw[key_start..val_start]);
        out.push_str("[REDACTED]");
        if val_end < bytes.len() {
            out.push(quote as char);
            Some(val_end + 1)
        } else {
            Some(val_end)
        }
    } else {
        let val_start = j;
        let mut val_end = val_start;
        while val_end < bytes.len()
            && !bytes[val_end].is_ascii_whitespace()
            && !matches!(bytes[val_end], b',' | b'}' | b']' | b';' | b')')
        {
            val_end += 1;
        }
        let val = &raw[val_start..val_end];
        if !should_redact_value(val) {
            return None;
        }
        out.push_str(&raw[key_start..val_start]);
        out.push_str("[REDACTED]");
        Some(val_end)
    }
}

fn is_token_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b'+' | b'/' | b'=')
}

fn is_sensitive_key(raw_key: &str) -> bool {
    let lower = raw_key.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "password"
            | "passwd"
            | "secret"
            | "token"
            | "api_key"
            | "apikey"
            | "api-key"
            | "access_key"
            | "private_key"
            | "client_secret"
            | "authorization"
            | "cookie"
            | "set-cookie"
            | "credential"
            | "credentials"
            | "database_url"
    ) {
        return true;
    }
    lower.ends_with("_password")
        || lower.ends_with("_passwd")
        || lower.ends_with("_secret")
        || lower.ends_with("_api_key")
        || lower.ends_with("_apikey")
        || lower.ends_with("_access_key")
        || lower.ends_with("_private_key")
        || lower.ends_with("_token")
        || lower.ends_with("-token")
        || lower.ends_with("-secret")
        || lower.ends_with("-api-key")
        || lower.ends_with("-access-key")
        || lower.ends_with("-private-key")
        || lower.ends_with("-secret-key")
        || lower.ends_with("-auth-key")
}

fn should_redact_value(val: &str) -> bool {
    let t = val.trim();
    if t.len() < 4 {
        return false;
    }
    if t == "[REDACTED]" || t == "[REDACTED_JWT]" || t == "[REDACTED_PRIVATE_KEY]" {
        return false;
    }
    if matches!(
        t.to_ascii_lowercase().as_str(),
        "true" | "false" | "null" | "none" | "undefined" | "redacted"
    ) {
        return false;
    }
    if t.chars().all(|c| c.is_ascii_digit()) {
        return false;
    }
    true
}
