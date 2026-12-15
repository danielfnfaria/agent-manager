//! Passive prompt hook (`UserPromptSubmit` / `PreInvocation`): silent per-session
//! prompt & preference capture, 1st-turn briefing fallback when `SessionStart`
//! did not deliver, and explicit `reload context` recap injection.

use super::checkpoint::{
    MAX_DETECTED_PREFERENCES, MAX_SESSION_TURNS, MAX_TURN_PROMPT_CHARS, SessionCheckpoint,
    SessionTurn, read_session_checkpoint, write_checkpoint,
};
use super::redact::redact_sensitive;
use super::{
    clean_snippet, clean_snippet_280, clean_turn_text, extract_project_dir, extract_session_id,
    extract_transcript_path, extract_user_request_tag_or_plain, new_empty_checkpoint,
    prompts_match, push_unique_bounded, read_git_branch,
};
use crate::MemoryStore;
use crate::brief::{DEFAULT_BRIEF_MAX_CHARS, build_brief_excluding_session};
use crate::install::InstallAgent;
use crate::model::truncate_chars;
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
/// Follows the silent-capture lifecycle pattern:
/// 1. Silently logs the prompt (and any detected durable preference) into the
///    session's isolated checkpoint file (`_checkpoints/<session_id>.md`).
/// 2. Returns `{}` on normal turns — mid-session memory recall happens on
///    demand via MCP (`memory_search` / `memory_read`), avoiding repetitive
///    per-turn context injection.
/// 3. Injects context only on:
///    - an explicit `reload context` / `recarregar contexto` prompt (injects
///      the project briefing + current session recap, e.g. after compaction), or
///    - 1st-turn briefing fallback when `SessionStart` has not yet delivered
///      a briefing for this `session_id` (for harnesses that ignore `SessionStart`).
///
/// Strictly fail-open: returns `{}` on non-zero `invocationNum`, empty prompts,
/// missing vault, or any error.
pub fn run_hook_prompt(
    agent: InstallAgent,
    vault_dir: &Path,
    stdin_json: &str,
    fallback_cwd: &Path,
    max_chars: Option<usize>,
) -> String {
    let payload: Value = serde_json::from_str(stdin_json).unwrap_or(Value::Null);

    // Antigravity `PreInvocation` fires before EVERY model call inside a turn;
    // gate strictly on `invocationNum == 0` so we run at most once per user turn.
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
    let reload_requested = is_reload_context_trigger(&prompt);
    let detected_pref = if reload_requested {
        None
    } else {
        detect_durable_preference(&prompt)
    };

    // Always capture user prompt & detected preferences silently into the session log
    // (skip overwriting last_user_prompt when the user only typed `reload context`).
    let existing_cp = session_id
        .as_deref()
        .and_then(|sid| read_session_checkpoint(vault_dir, &project_id, sid));
    let transcript_path = extract_transcript_path(&payload);
    if !reload_requested {
        if let Some(sid) = session_id.as_deref() {
            capture_prompt_checkpoint(
                vault_dir,
                &project_id,
                &project_dir,
                agent,
                sid,
                &prompt,
                detected_pref.as_deref(),
                transcript_path.as_deref(),
            );
        }
    }

    if !vault_dir.exists() {
        return "{}\n".to_owned();
    }

    if reload_requested {
        let budget = max_chars.unwrap_or(DEFAULT_BRIEF_MAX_CHARS);
        return deliver_reload_context(
            agent,
            vault_dir,
            &project_id,
            session_id.as_deref(),
            existing_cp.as_ref(),
            budget,
        );
    }

    // 1st-turn fallback delivery for harnesses where `SessionStart` did not deliver.
    if let Some(sid) = session_id.as_deref() {
        let budget = max_chars.unwrap_or(DEFAULT_BRIEF_MAX_CHARS);
        return deliver_fallback_brief_if_needed(agent, vault_dir, &project_id, sid, budget);
    }

    "{}\n".to_owned()
}

/// Returns `true` when the user prompt explicitly requests reloading session
/// memory context (e.g. after context compaction).
pub fn is_reload_context_trigger(raw: &str) -> bool {
    let first_line = raw.lines().next().unwrap_or("").trim();
    let folded = fold_ascii_lower(first_line);
    let cleaned = folded.trim_start_matches(['/', '!', '@']).trim();
    const TRIGGERS: &[&str] = &[
        "reload context",
        "reload-context",
        "reload memory",
        "recarregar contexto",
        "recarrega contexto",
        "recarregar memoria",
        "recarrega memoria",
    ];
    TRIGGERS.iter().any(|t| {
        cleaned == *t
            || cleaned
                .strip_prefix(t)
                .is_some_and(|rest| rest.starts_with([' ', ':', '.', ',', '!', '?']))
    })
}

/// Silently records the user prompt (and any detected durable preference) into
/// the session's isolated checkpoint file (`_checkpoints/<session_id>.md`).
#[allow(clippy::too_many_arguments)]
fn capture_prompt_checkpoint(
    vault_dir: &Path,
    project_id: &str,
    project_dir: &Path,
    agent: InstallAgent,
    session_id: &str,
    prompt: &str,
    detected_pref: Option<&str>,
    transcript_path: Option<&Path>,
) {
    let now = current_utc_rfc3339();
    let mut cp = read_session_checkpoint(vault_dir, project_id, session_id).unwrap_or_else(|| {
        new_empty_checkpoint(
            session_id.to_owned(),
            agent,
            "prompt",
            project_id,
            project_dir,
            &now,
        )
    });
    // Upgrade legacy single-turn checkpoints into multi-turn before appending a new turn
    // so the prior turn's goal/output/files are never overwritten.
    if cp.turns.is_empty() && (cp.last_user_prompt.is_some() || cp.last_assistant_summary.is_some())
    {
        cp.turns = cp.effective_turns();
    }
    cp.updated_at = now.clone();
    cp.event = "prompt".to_owned();
    cp.status = "active".to_owned();
    cp.project_id = Some(project_id.to_owned());
    cp.cwd = Some(project_dir.to_string_lossy().into_owned());
    if cp.started_at.is_empty() {
        cp.started_at = now.clone();
    }
    if cp.branch.is_none() {
        cp.branch = read_git_branch(project_dir);
    }
    if cp.transcript_path.is_none() {
        cp.transcript_path = transcript_path.map(|p| p.to_string_lossy().into_owned());
    }
    if let Some(goal) = clean_snippet_280(prompt) {
        cp.last_user_prompt = Some(redact_sensitive(&goal));
    }
    if let Some(full_prompt) = clean_turn_text(prompt, MAX_TURN_PROMPT_CHARS) {
        let redacted = redact_sensitive(&full_prompt);
        let same_open_turn = cp.turns.last().is_some_and(|last| {
            last.effective_status() == "open"
                && last
                    .user_prompt
                    .as_deref()
                    .is_some_and(|p| prompts_match(p, &redacted))
        });
        if same_open_turn {
            if let Some(last) = cp.turns.last_mut() {
                last.ts = now;
                last.user_prompt = Some(redacted);
            }
        } else {
            cp.turns.push(SessionTurn {
                ts: now,
                status: "open".to_owned(),
                user_prompt: Some(redacted),
                assistant_summary: None,
                touched_files: Vec::new(),
                tools: Vec::new(),
            });
            if cp.turns.len() > MAX_SESSION_TURNS {
                let start = cp.turns.len() - MAX_SESSION_TURNS;
                cp.turns = cp.turns.split_off(start);
            }
        }
    }
    if let Some(pref) = detected_pref {
        push_unique_bounded(
            &mut cp.detected_preferences,
            redact_sensitive(pref),
            MAX_DETECTED_PREFERENCES,
        );
    }
    let _ = write_checkpoint(vault_dir, project_id, &cp);
}

fn deliver_fallback_brief_if_needed(
    agent: InstallAgent,
    vault_dir: &Path,
    project_id: &str,
    session_id: &str,
    budget: usize,
) -> String {
    let Ok(store) = MemoryStore::open(vault_dir) else {
        return "{}\n".to_owned();
    };
    if store
        .usage()
        .has_session_brief_delivery(project_id, session_id)
        .unwrap_or(false)
    {
        return "{}\n".to_owned();
    }
    let Ok(briefing) = build_brief_excluding_session(&store, project_id, budget, Some(session_id))
    else {
        return "{}\n".to_owned();
    };
    if briefing.stats.pending_handoffs == 0
        && briefing.stats.recent_checkpoints == 0
        && briefing.stats.project_pages == 0
        && briefing.stats.global_rules == 0
    {
        return "{}\n".to_owned();
    }

    record_prompt_brief_usage(
        &store,
        agent,
        project_id,
        Some(session_id),
        "hook_prompt_fallback",
        briefing.stats.chars,
        briefing.stats.max_chars,
    );
    format_prompt_output(agent, &briefing.rendered)
}

fn deliver_reload_context(
    agent: InstallAgent,
    vault_dir: &Path,
    project_id: &str,
    session_id: Option<&str>,
    current_cp: Option<&SessionCheckpoint>,
    budget: usize,
) -> String {
    let Ok(store) = MemoryStore::open(vault_dir) else {
        return "{}\n".to_owned();
    };
    let Ok(briefing) = build_brief_excluding_session(&store, project_id, budget, session_id) else {
        return "{}\n".to_owned();
    };

    let mut rendered = briefing.rendered;
    if let Some(cp) = current_cp {
        let recap = format_current_session_recap(cp);
        if !recap.is_empty() {
            rendered.push_str("\n## Current Session Recap\n\n");
            rendered.push_str(&recap);
        }
    }
    let final_text = truncate_chars(rendered.trim_end(), briefing.stats.max_chars);
    if final_text.is_empty() {
        return "{}\n".to_owned();
    }

    record_prompt_brief_usage(
        &store,
        agent,
        project_id,
        session_id,
        "hook_prompt_reload",
        final_text.chars().count(),
        briefing.stats.max_chars,
    );
    format_prompt_output(agent, &final_text)
}

fn format_current_session_recap(cp: &SessionCheckpoint) -> String {
    let mut out = String::new();
    if let Some(branch) = cp.branch.as_deref().filter(|s| !s.trim().is_empty()) {
        out.push_str(&format!("- Branch: `{branch}`\n"));
    }
    if let Some(goal) = cp.last_user_prompt.as_deref() {
        out.push_str(&format!("- Last goal: {}\n", truncate_chars(goal, 220)));
    }
    if let Some(summary) = cp.last_assistant_summary.as_deref() {
        out.push_str(&format!(
            "- Last output: {}\n",
            truncate_chars(summary, 280)
        ));
    }
    if !cp.touched_files.is_empty() {
        out.push_str(&format!("- Files: {}\n", cp.touched_files.join(", ")));
    }
    if !cp.detected_preferences.is_empty() {
        out.push_str(&format!(
            "- Detected preferences: {}\n",
            cp.detected_preferences.join(" ; ")
        ));
    }
    out
}

fn record_prompt_brief_usage(
    store: &MemoryStore,
    agent: InstallAgent,
    project_id: &str,
    session_id: Option<&str>,
    action: &str,
    chars: usize,
    max_chars: usize,
) {
    let _ = store.record_usage(&UsageEventInput {
        ts: None,
        source: UsageSource::Cli,
        agent: agent.as_str().to_owned(),
        session_key: session_id.map(str::to_owned),
        project_id: project_id.to_owned(),
        tool: "memory_brief".to_owned(),
        action: Some(action.to_owned()),
        scope: None,
        page_ref: None,
        query: None,
        hit_count: None,
        top_refs: Vec::new(),
        chars_returned: Some(chars),
        budget_chars: Some(max_chars),
        truncated: Some(chars >= max_chars.saturating_sub(8)),
        duration_ms: None,
        ok: true,
    });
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
