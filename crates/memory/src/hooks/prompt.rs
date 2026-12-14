//! Passive prompt hook (`UserPromptSubmit` / `PreInvocation`): bilingual
//! durable-preference detection and zero-LLM contextual vault recall.

use super::checkpoint::{MAX_DETECTED_PREFERENCES, read_session_checkpoint, write_checkpoint};
use super::redact::redact_sensitive;
use super::{
    clean_snippet, clean_snippet_280, extract_project_dir, extract_session_id,
    extract_user_request_tag_or_plain, new_empty_checkpoint, push_unique_bounded, read_git_branch,
};
use crate::MemoryStore;
use crate::db::SearchHit;
use crate::install::InstallAgent;
use crate::model::{SearchScope, truncate_chars};
use crate::project::resolve_project_id;
use crate::telemetry::{UsageEventInput, UsageSource};
use crate::vault::current_utc_rfc3339;
use serde_json::{Value, json};
use std::collections::HashSet;
use std::path::Path;

/// Default character budget for `prompt` hook contextual injection.
pub const DEFAULT_PROMPT_MAX_CHARS: usize = 1_200;

/// Minimum allowed character budget for `prompt` hook injection.
pub const MIN_PROMPT_MAX_CHARS: usize = 300;

/// Maximum allowed character budget for `prompt` hook injection.
pub const MAX_PROMPT_MAX_CHARS: usize = 4_000;

/// Maximum contextual vault search hits surfaced on a prompt hook.
const PROMPT_RECALL_LIMIT: usize = 3;

/// Formats the agent-specific `UserPromptSubmit` / `PreInvocation` stdout JSON envelope.
pub fn format_prompt_output(agent: InstallAgent, context_markdown: &str) -> String {
    if context_markdown.trim().is_empty() {
        return "{}\n".to_owned();
    }
    let payload = match agent {
        InstallAgent::Claude | InstallAgent::Codex => json!({
            "hookSpecificOutput": {
                "hookEventName": "UserPromptSubmit",
                "additionalContext": context_markdown
            }
        }),
        InstallAgent::Antigravity => json!({
            "injectSteps": [
                {
                    "systemMessage": {
                        "systemMessage": context_markdown
                    }
                }
            ]
        }),
        InstallAgent::OpenCode => json!({}),
    };
    serde_json::to_string(&payload).unwrap_or_else(|_| "{}".to_owned()) + "\n"
}

/// Handles a passive `UserPromptSubmit` (Claude Code) or `PreInvocation`
/// (Antigravity CLI, gated on `invocationNum == 0`) hook invocation.
///
/// Runs a fast, zero-LLM PT-BR/EN durable preference/rule detector and
/// contextual FTS5/tag/link vault recall, injecting compact guidance only when
/// relevant. Strictly fail-open: returns `{}` on non-zero `invocationNum`,
/// empty prompts, no signal, or any error.
pub fn run_hook_prompt(
    agent: InstallAgent,
    vault_dir: &Path,
    stdin_json: &str,
    fallback_cwd: &Path,
    max_chars: Option<usize>,
) -> String {
    let payload: Value = serde_json::from_str(stdin_json).unwrap_or(Value::Null);

    // Antigravity `PreInvocation` fires before EVERY model call inside a turn;
    // gate strictly on `invocationNum == 0` so we inject at most once per user turn.
    if agent == InstallAgent::Antigravity
        && payload
            .get("invocationNum")
            .and_then(Value::as_u64)
            .is_some_and(|inv| inv > 0)
    {
        return "{}\n".to_owned();
    }

    let Some(prompt) = extract_prompt_text(&payload) else {
        return "{}\n".to_owned();
    };

    let project_dir = extract_project_dir(&payload, fallback_cwd);
    let session_id = extract_session_id(&payload);
    let project_id = resolve_project_id(&project_dir);
    let budget = max_chars
        .unwrap_or(DEFAULT_PROMPT_MAX_CHARS)
        .clamp(MIN_PROMPT_MAX_CHARS, MAX_PROMPT_MAX_CHARS);

    let detected_pref = detect_durable_preference(&prompt);
    if let (Some(pref), Some(sid)) = (detected_pref.as_deref(), session_id.as_deref()) {
        persist_detected_preference(
            vault_dir,
            &project_id,
            &project_dir,
            agent,
            sid,
            &prompt,
            pref,
        );
    }

    let recall_hits = recall_prompt_memories(
        vault_dir,
        &project_id,
        agent,
        session_id.as_deref(),
        &prompt,
        budget,
    );

    if detected_pref.is_none() && recall_hits.is_empty() {
        return "{}\n".to_owned();
    }

    let rendered = render_prompt_context(detected_pref.as_deref(), &recall_hits, budget);
    let final_text = truncate_chars(rendered.trim_end(), budget);
    format_prompt_output(agent, &final_text)
}

/// Persists a detected durable preference into the session's own checkpoint as a
/// crash-safe fallback so it survives even if the model forgets `memory_write`
/// or the session ends abruptly before `Stop`.
fn persist_detected_preference(
    vault_dir: &Path,
    project_id: &str,
    project_dir: &Path,
    agent: InstallAgent,
    session_id: &str,
    prompt: &str,
    pref: &str,
) {
    let now = current_utc_rfc3339();
    let mut cp = read_session_checkpoint(vault_dir, project_id, session_id).unwrap_or_else(|| {
        new_empty_checkpoint(session_id.to_owned(), agent, "prompt", project_dir, &now)
    });
    cp.updated_at = now;
    if cp.branch.is_none() {
        cp.branch = read_git_branch(project_dir);
    }
    if let Some(goal) = clean_snippet_280(prompt) {
        cp.last_user_prompt = Some(redact_sensitive(&goal));
    }
    push_unique_bounded(
        &mut cp.detected_preferences,
        redact_sensitive(pref),
        MAX_DETECTED_PREFERENCES,
    );
    let _ = write_checkpoint(vault_dir, project_id, &cp);
}

/// Zero-LLM contextual vault recall (strictly read-only if vault does not exist).
fn recall_prompt_memories(
    vault_dir: &Path,
    project_id: &str,
    agent: InstallAgent,
    session_id: Option<&str>,
    prompt: &str,
    budget: usize,
) -> Vec<SearchHit> {
    if !vault_dir.exists() {
        return Vec::new();
    }
    let Some(query) = extract_prompt_search_query(prompt) else {
        return Vec::new();
    };
    let Ok(store) = MemoryStore::open(vault_dir) else {
        return Vec::new();
    };
    let Ok(hits) = store.search(project_id, &query, SearchScope::All, PROMPT_RECALL_LIMIT) else {
        return Vec::new();
    };
    if hits.is_empty() {
        return Vec::new();
    }

    let top_refs: Vec<String> = hits.iter().map(|h| h.page_ref.clone()).collect();
    let _ = store.record_usage(&UsageEventInput {
        ts: None,
        source: UsageSource::Cli,
        agent: agent.as_str().to_owned(),
        session_key: session_id.map(str::to_owned),
        project_id: project_id.to_owned(),
        tool: "memory_search".to_owned(),
        action: Some("hook_prompt".to_owned()),
        scope: Some(SearchScope::All.as_str().to_owned()),
        page_ref: None,
        query: Some(query),
        hit_count: Some(hits.len()),
        top_refs,
        chars_returned: None,
        budget_chars: Some(budget),
        truncated: None,
        duration_ms: None,
        ok: true,
    });
    hits
}

fn render_prompt_context(
    detected_pref: Option<&str>,
    recall_hits: &[SearchHit],
    budget: usize,
) -> String {
    let mut rendered = String::new();
    if let Some(pref) = detected_pref {
        let safe_pref = redact_sensitive(pref);
        rendered.push_str(&format!(
            "[agent-memory] Durable preference/rule detected in user prompt: \"{safe_pref}\"\n\
             Persist it via `memory_write` (`scope: \"project\"`, `kind: \"rule\"`) after checking `memory_search` to update any existing rule page instead of duplicating. Ask the user before promoting to `scope: \"global\"`.\n"
        ));
    }

    if !recall_hits.is_empty() {
        if !rendered.is_empty() {
            rendered.push('\n');
        }
        rendered.push_str(
            "[agent-memory] Relevant vault memories for this prompt (call `memory_read` if needed):\n",
        );
        for hit in recall_hits {
            let snippet = clean_snippet(&hit.snippet, 160).unwrap_or_default();
            let line = if snippet.is_empty() {
                format!("- `{}` — {}\n", hit.page_ref, hit.title)
            } else {
                format!("- `{}` — {}: {}\n", hit.page_ref, hit.title, snippet)
            };
            if rendered.chars().count() + line.chars().count() > budget {
                break;
            }
            rendered.push_str(&line);
        }
    }
    rendered
}

fn extract_prompt_text(payload: &Value) -> Option<String> {
    let raw = payload
        .get("prompt")
        .or_else(|| payload.get("lastUserInput"))
        .or_else(|| payload.get("userInput"))
        .and_then(Value::as_str)?;
    let extracted = extract_user_request_tag_or_plain(raw)?;
    let trimmed = extracted.trim();
    if trimmed.is_empty()
        || trimmed.starts_with("<SYSTEM_MESSAGE>")
        || trimmed.starts_with("<RULE[")
        || trimmed.starts_with("[Request interrupted")
    {
        return None;
    }
    Some(trimmed.to_owned())
}

/// Strips fenced Markdown code blocks (```` ```...``` ````) so pasted code or
/// logs never trigger preference rules or pollute contextual recall keywords.
fn strip_fenced_code_blocks(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut in_fence = false;
    for line in raw.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") {
            in_fence = !in_fence;
            continue;
        }
        if !in_fence {
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}

/// Accent-tolerant ASCII lowercase folding for bilingual PT-BR / EN matching.
pub(crate) fn fold_ascii_lower(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        let mapped = match ch {
            'A'..='Z' => ch.to_ascii_lowercase(),
            'á' | 'à' | 'â' | 'ã' | 'ä' | 'Á' | 'À' | 'Â' | 'Ã' | 'Ä' => 'a',
            'é' | 'è' | 'ê' | 'ë' | 'É' | 'È' | 'Ê' | 'Ë' => 'e',
            'í' | 'ì' | 'î' | 'ï' | 'Í' | 'Ì' | 'Î' | 'Ï' => 'i',
            'ó' | 'ò' | 'ô' | 'õ' | 'ö' | 'Ó' | 'Ò' | 'Ô' | 'Õ' | 'Ö' => 'o',
            'ú' | 'ù' | 'û' | 'ü' | 'Ú' | 'Ù' | 'Û' | 'Ü' => 'u',
            'ç' | 'Ç' => 'c',
            'ñ' | 'Ñ' => 'n',
            other => other,
        };
        out.push(mapped);
    }
    out
}

const EXPLICIT_MEMORY_CUES: &[&str] = &[
    // PT-BR
    "lembre-se",
    "lembre que",
    "lembra que",
    "lembre de",
    "lembra de",
    "salve na memoria",
    "salva na memoria",
    "salve isso na memoria",
    "guarde na memoria",
    "guarda na memoria",
    "anote na memoria",
    "anota na memoria",
    "salve essa preferencia",
    "salva essa preferencia",
    "salve essa regra",
    "salva essa regra",
    "registre essa regra",
    "registre essa preferencia",
    "memorize",
    // EN
    "remember that",
    "remember to",
    "save to memory",
    "save this preference",
    "save this rule",
    "store in memory",
    "keep in mind",
];

const DURABLE_PREFERENCE_CUES: &[&str] = &[
    // PT-BR
    "a partir de agora",
    "daqui pra frente",
    "daqui para frente",
    "de hoje em diante",
    "toda vez que",
    "sempre que ",
    "nunca mais",
    "nunca pergunte",
    "nunca peca",
    "nunca faca",
    "nunca use",
    "nunca rode",
    "sempre execute",
    "sempre rode",
    "sempre use",
    "sempre faca",
    "sempre responda",
    "sempre prefira",
    "nao pergunte",
    "nao peca confirmacao",
    "nao precisa pedir",
    "nao precisa perguntar",
    "nao quero que voce",
    "prefiro que voce",
    "minha preferencia",
    "por padrao",
    "como regra",
    "regra:",
    "preferencia:",
    // EN
    "from now on",
    "going forward",
    "every time you",
    "whenever you",
    "never ask",
    "never use",
    "never run",
    "never do",
    "always run",
    "always use",
    "always execute",
    "always prefer",
    "always respond",
    "don't ask for confirmation",
    "do not ask for confirmation",
    "no need to ask",
    "my preference is",
    "as a rule",
    "by default,",
    "rule:",
    "preference:",
];

/// Fast, zero-LLM bilingual (PT-BR & EN) detector for durable user preferences,
/// workflow rules, and explicit memory instructions.
///
/// Ignores fenced code blocks and ordinary questions (unless an explicit memory
/// cue is present). Returns a concise cleaned snippet (up to 240 chars) when matched.
pub fn detect_durable_preference(raw: &str) -> Option<String> {
    let prose = strip_fenced_code_blocks(raw);
    let trimmed = prose.trim();
    if trimmed.chars().count() < 12
        || trimmed.starts_with("<SYSTEM_MESSAGE>")
        || trimmed.starts_with("<RULE[")
    {
        return None;
    }

    // Inspect line by line (and sentence by sentence within long lines) so a
    // specific rule embedded in a longer message is cleanly extracted.
    for line in trimmed.lines() {
        let line_trim = line.trim();
        if line_trim.chars().count() < 10 {
            continue;
        }
        let folded = fold_ascii_lower(line_trim);
        if EXPLICIT_MEMORY_CUES.iter().any(|cue| folded.contains(cue)) {
            return clean_snippet(line_trim, 240);
        }
        // Skip pure questions for softer workflow cues to avoid false positives.
        if line_trim.ends_with('?') {
            continue;
        }
        if DURABLE_PREFERENCE_CUES
            .iter()
            .any(|cue| folded.contains(cue))
        {
            return clean_snippet(line_trim, 240);
        }
    }

    None
}

const PROMPT_STOP_WORDS: &[&str] = &[
    // English stop words, directive filler & conversational verbs
    "the",
    "and",
    "for",
    "that",
    "this",
    "with",
    "from",
    "have",
    "will",
    "would",
    "could",
    "should",
    "what",
    "when",
    "where",
    "which",
    "while",
    "about",
    "into",
    "your",
    "please",
    "thanks",
    "thank",
    "hello",
    "continue",
    "proceed",
    "okay",
    "sure",
    "just",
    "make",
    "want",
    "need",
    "help",
    "look",
    "check",
    "here",
    "there",
    "them",
    "they",
    "then",
    "than",
    "some",
    "more",
    "also",
    "very",
    "only",
    "does",
    "dont",
    "cant",
    "always",
    "never",
    "every",
    "going",
    "forward",
    "remember",
    "preference",
    "rule",
    "default",
    "using",
    "running",
    "working",
    "without",
    "asking",
    "confirm",
    "confirmation",
    // Portuguese stop words, directive filler & conversational verbs
    "para",
    "com",
    "que",
    "uma",
    "como",
    "mais",
    "mas",
    "por",
    "isso",
    "este",
    "esta",
    "esse",
    "essa",
    "aqui",
    "voce",
    "voces",
    "pode",
    "podemos",
    "quero",
    "preciso",
    "precisa",
    "vamos",
    "certo",
    "beleza",
    "obrigado",
    "obrigada",
    "continuar",
    "continua",
    "agora",
    "fazer",
    "faca",
    "favor",
    "tudo",
    "muito",
    "tambem",
    "onde",
    "quando",
    "qual",
    "quais",
    "pelo",
    "pela",
    "pelos",
    "pelas",
    "sobre",
    "entre",
    "depois",
    "antes",
    "sempre",
    "nunca",
    "ainda",
    "mesmo",
    "apenas",
    "entao",
    "porque",
    "tenho",
    "temos",
    "estou",
    "estao",
    "partir",
    "frente",
    "hoje",
    "diante",
    "toda",
    "execute",
    "executar",
    "rodar",
    "rode",
    "usar",
    "perguntar",
    "pergunte",
    "pedir",
    "peca",
    "mexer",
    "lembre",
    "lembra",
    "salve",
    "salva",
    "regra",
    "preferencia",
    "padrao",
];

const SHORT_TECH_TOKENS: &[&str] = &[
    "mcp", "tui", "sql", "fts", "wal", "cli", "agy", "git", "ssh", "aws", "k8s", "api", "dns",
    "tls", "jwt", "env", "log", "bug", "fix", "tag", "rrf", "hud", "spa", "csp", "xdg",
];

/// Extracts compact, stop-word-filtered search keywords from a user prompt for
/// zero-LLM contextual vault recall. Returns `None` for casual/filler prompts.
pub fn extract_prompt_search_query(raw: &str) -> Option<String> {
    let prose = strip_fenced_code_blocks(raw);
    let mut tech_terms = Vec::new();
    let mut general_terms = Vec::new();
    let mut seen = HashSet::new();

    for token in prose.split(|c: char| !c.is_alphanumeric() && c != '_' && c != '-' && c != '/') {
        let cleaned = token.trim_matches(|c: char| !c.is_alphanumeric());
        if cleaned.is_empty() {
            continue;
        }
        let folded = fold_ascii_lower(cleaned);
        let char_len = folded.chars().count();
        if char_len < 3 {
            continue;
        }
        let is_short_tech = char_len == 3 && SHORT_TECH_TOKENS.contains(&folded.as_str());
        if char_len == 3 && !is_short_tech {
            continue;
        }
        if PROMPT_STOP_WORDS.contains(&folded.as_str()) {
            continue;
        }
        if folded.chars().all(|c| c.is_ascii_digit()) {
            continue;
        }
        if seen.insert(folded) {
            let is_code_like = is_short_tech
                || cleaned.contains('_')
                || cleaned.contains('-')
                || cleaned.contains('/')
                || cleaned.chars().skip(1).any(|c| c.is_ascii_uppercase());
            if is_code_like {
                tech_terms.push(cleaned.to_owned());
            } else {
                general_terms.push(cleaned.to_owned());
            }
        }
    }

    tech_terms.extend(general_terms);
    tech_terms.truncate(12);

    if tech_terms.is_empty() {
        None
    } else {
        Some(tech_terms.join(" "))
    }
}
