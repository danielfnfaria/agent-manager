//! Zero-dependency secret redaction for passive hook checkpoints, session turns,
//! and tool traces.

/// Redacts common secret patterns (private keys, webhook URLs, sensitive URL
/// query parameters, URL credentials, Bearer/Basic auth tokens, API key
/// prefixes, JWTs, and sensitive key-value pairs) with zero external regex
/// dependencies.
pub fn redact_sensitive(raw: &str) -> String {
    let s = redact_pem_blocks(raw);
    let s = redact_webhook_urls(&s);
    let s = redact_url_query_params(&s);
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

fn redact_webhook_urls(raw: &str) -> String {
    const PATH_MARKERS: &[&str] = &[
        "hooks.slack.com/services/",
        "hooks.slack.com/triggers/",
        "hooks.slack.com/workflows/",
        "webhook.office.com/webhookb2/",
        "webhook.office.com/webhook/",
        "outlook.office.com/webhook/",
        "discord.com/api/webhooks/",
        "discordapp.com/api/webhooks/",
    ];

    let lower = raw.to_ascii_lowercase();
    let mut out = String::with_capacity(raw.len());
    let mut i = 0;

    while i < raw.len() {
        let mut matched_len = None;
        for marker in PATH_MARKERS {
            if lower[i..].starts_with(marker) {
                matched_len = Some(marker.len());
                break;
            }
        }
        if let Some(mlen) = matched_len {
            let secret_start = i + mlen;
            out.push_str(&raw[i..secret_start]);
            let rest = &raw[secret_start..];
            if rest.starts_with("[REDACTED]") {
                out.push_str("[REDACTED]");
                i = secret_start + "[REDACTED]".len();
                continue;
            }
            let secret_end_rel = rest
                .find(|c: char| {
                    c.is_whitespace()
                        || matches!(c, '?' | '#' | '"' | '\'' | ')' | '>' | ']' | ',' | ';')
                })
                .unwrap_or(rest.len());
            let secret = &rest[..secret_end_rel];
            if !secret.is_empty() {
                out.push_str("[REDACTED]");
            }
            i = secret_start + secret_end_rel;
            continue;
        }

        // Power Automate / Azure Logic Apps workflow secret path (`.../workflows/<id>/triggers/...`)
        // Keep host & structure while redacting the workflow token and query `sig=` (handled next).
        if let Some(wf_end) = try_redact_logic_app_workflow(raw, &lower, i, &mut out) {
            i = wf_end;
            continue;
        }

        if !push_next_char(raw, &mut i, &mut out) {
            break;
        }
    }
    out
}

fn try_redact_logic_app_workflow(
    raw: &str,
    lower: &str,
    i: usize,
    out: &mut String,
) -> Option<usize> {
    const HOSTS: &[&str] = &[".logic.azure.com", ".powerplatform.com"];
    let host_marker = HOSTS.iter().find(|h| lower[i..].starts_with(*h))?;
    let after_host = &lower[i + host_marker.len()..];
    let url_end_rel = after_host
        .find(|c: char| {
            c.is_whitespace() || matches!(c, '?' | '#' | '"' | '\'' | ')' | '>' | ',' | ';')
        })
        .unwrap_or(after_host.len());
    let path_slice_lower = &after_host[..url_end_rel];
    let wf_pos = path_slice_lower.find("/workflows/")?;
    let id_start = i + host_marker.len() + wf_pos + "/workflows/".len();
    let rest_after_wf = &raw[id_start..i + host_marker.len() + url_end_rel];
    if rest_after_wf.starts_with("[REDACTED]") {
        return None;
    }
    let id_len = rest_after_wf.find('/').unwrap_or(rest_after_wf.len());
    let wf_id = &rest_after_wf[..id_len];
    if wf_id.len() < 8 {
        return None;
    }
    out.push_str(&raw[i..id_start]);
    out.push_str("[REDACTED]");
    Some(id_start + id_len)
}

fn redact_url_query_params(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = String::with_capacity(raw.len());
    let mut i = 0;

    while i < bytes.len() {
        if bytes[i] == b'?' || bytes[i] == b'&' {
            let delim_pos = i;
            let key_start = i + 1;
            let mut key_end = key_start;
            while key_end < bytes.len()
                && (bytes[key_end].is_ascii_alphanumeric()
                    || matches!(bytes[key_end], b'_' | b'-' | b'.'))
            {
                key_end += 1;
            }
            if key_end > key_start && key_end < bytes.len() && bytes[key_end] == b'=' {
                let param_name = &raw[key_start..key_end];
                if is_sensitive_query_param(param_name) {
                    let val_start = key_end + 1;
                    if raw[val_start..].starts_with("[REDACTED]")
                        || raw[val_start..].starts_with("[REDACTED_JWT]")
                        || raw[val_start..].starts_with("[REDACTED_PRIVATE_KEY]")
                    {
                        out.push_str(&raw[delim_pos..val_start]);
                        i = val_start;
                        continue;
                    }
                    let mut val_end = val_start;
                    while val_end < bytes.len()
                        && !bytes[val_end].is_ascii_whitespace()
                        && !matches!(
                            bytes[val_end],
                            b'&' | b'#' | b'"' | b'\'' | b')' | b'>' | b']' | b',' | b';'
                        )
                    {
                        val_end += 1;
                    }
                    let val = &raw[val_start..val_end];
                    if !val.is_empty() && should_redact_query_value(val) {
                        out.push_str(&raw[delim_pos..val_start]);
                        out.push_str("[REDACTED]");
                        i = val_end;
                        continue;
                    }
                }
            }
        }

        if !push_next_char(raw, &mut i, &mut out) {
            break;
        }
    }
    out
}

fn is_sensitive_query_param(raw_key: &str) -> bool {
    let lower = raw_key.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "sig"
            | "signature"
            | "token"
            | "access_token"
            | "refresh_token"
            | "id_token"
            | "auth"
            | "auth_token"
            | "apikey"
            | "api_key"
            | "api-key"
            | "key"
            | "secret"
            | "client_secret"
            | "password"
            | "passwd"
            | "pwd"
            | "sas"
            | "private_key"
            | "x-amz-signature"
            | "x-amz-security-token"
            | "x-amz-credential"
            | "x-goog-signature"
            | "x-goog-credential"
    ) || lower.ends_with("_sig")
        || lower.ends_with("_signature")
        || lower.ends_with("_token")
        || lower.ends_with("_secret")
        || lower.ends_with("_api_key")
        || lower.ends_with("_apikey")
        || lower.ends_with("_key")
        || lower.ends_with("-token")
        || lower.ends_with("-secret")
        || lower.ends_with("-key")
        || lower.ends_with("-signature")
}

fn should_redact_query_value(val: &str) -> bool {
    let t = val.trim();
    if t.len() < 4 {
        return false;
    }
    if t == "[REDACTED]" || t == "[REDACTED_JWT]" || t == "[REDACTED_PRIVATE_KEY]" {
        return false;
    }
    !matches!(
        t.to_ascii_lowercase().as_str(),
        "true" | "false" | "null" | "none" | "undefined" | "redacted"
    )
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
        } else if boundary
            && (lower_bytes[i..].starts_with(b"basic ") || lower_bytes[i..].starts_with(b"token "))
        {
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
        ("whsec_", 12),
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
        if raw[val_start..].starts_with("[REDACTED]")
            || raw[val_start..].starts_with("[REDACTED_JWT]")
            || raw[val_start..].starts_with("[REDACTED_PRIVATE_KEY]")
        {
            return None;
        }
        let mut val_end = val_start;
        while val_end < bytes.len()
            && !bytes[val_end].is_ascii_whitespace()
            && !matches!(
                bytes[val_end],
                b',' | b'}' | b']' | b';' | b')' | b'&' | b'#'
            )
        {
            val_end += 1;
        }
        let val = &raw[val_start..val_end];
        // Preserve already-redacted `Authorization: Bearer [REDACTED]` scheme words.
        if matches!(
            val.to_ascii_lowercase().as_str(),
            "bearer" | "basic" | "token"
        ) && raw[val_end..].trim_start().starts_with("[REDACTED]")
        {
            return None;
        }
        if !should_redact_value(val) {
            return None;
        }
        out.push_str(&raw[key_start..val_start]);
        out.push_str("[REDACTED]");
        Some(val_end)
    }
}

fn is_token_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b'+' | b'/' | b'=' | b'~' | b'%')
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
