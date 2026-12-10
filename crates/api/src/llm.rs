//! Call a llama.cpp server (`llama serve` / `llama-server`).
//!
//! `POST {base}/v1/chat/completions` takes OpenAI-style `messages`.
//! The reply text is `choices[0].message.content`.

use my_config::LlmServer;
use serde::Deserialize;

const CHAT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);
const CONNECT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(3);

/// `{base}` or `{base}/v1` both become `{base}/v1/chat/completions`.
pub fn chat_completions_url(base: &str) -> String {
    let base = base.trim().trim_end_matches('/');
    if base.ends_with("/v1") {
        format!("{base}/chat/completions")
    } else {
        format!("{base}/v1/chat/completions")
    }
}

#[derive(Deserialize)]
struct ChatResponse {
    choices: Vec<ChatChoice>,
}

#[derive(Deserialize)]
struct ChatChoice {
    message: ChatMessage,
}

#[derive(Deserialize)]
struct ChatMessage {
    content: Option<String>,
}

/// Send one prompt and return the assistant text. Non-streaming.
/// `api_key` is sent as a bearer token when it is not empty.
pub async fn chat_completion(base_url: &str, api_key: &str, prompt: &str) -> anyhow::Result<String> {
    let url = chat_completions_url(base_url);
    let client = reqwest::Client::builder()
        .connect_timeout(CONNECT_TIMEOUT)
        .timeout(CHAT_TIMEOUT)
        .build()?;
    let body = serde_json::json!({
        "model": "local",
        "messages": [
            {"role": "user", "content": prompt}
        ]
    });
    let mut request = client.post(&url).json(&body);
    let key = api_key.trim();
    if !key.is_empty() {
        request = request.bearer_auth(key);
    }
    let resp = request.send().await?;
    let status = resp.status();
    let text = resp.text().await?;
    if !status.is_success() {
        anyhow::bail!("LLM HTTP {status} from {url}: {text}");
    }
    let parsed: ChatResponse = serde_json::from_str(&text)
        .map_err(|e| anyhow::anyhow!("LLM response from {url} was not chat completions JSON: {e}: {text}"))?;
    let content = parsed
        .choices
        .first()
        .and_then(|choice| choice.message.content.as_deref())
        .unwrap_or("")
        .trim()
        .to_string();
    if content.is_empty() {
        anyhow::bail!("LLM returned an empty reply");
    }
    Ok(content)
}

/// Try each server in order. The first server that returns a reply is used.
pub async fn chat_completion_first(servers: &[LlmServer], prompt: &str) -> anyhow::Result<String> {
    let servers: Vec<&LlmServer> = servers
        .iter()
        .filter(|server| !server.url.trim().is_empty())
        .collect();
    if servers.is_empty() {
        anyhow::bail!("No LLM server URL");
    }
    let mut errors = Vec::new();
    for server in servers {
        match chat_completion(&server.url, &server.api_key, prompt).await {
            Ok(text) => return Ok(text),
            Err(e) => errors.push(format!("{}: {e}", server.url)),
        }
    }
    anyhow::bail!("{}", errors.join("; "))
}
