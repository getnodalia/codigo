// SPDX-License-Identifier: MIT OR Apache-2.0
//! One step of the agent: the conversation so far, the tools the model may call, and what it
//! answered, in the provider's own tool-calling format.
//!
//! A step ends with some text, some tool calls, or both. The loop that runs the calls and asks
//! again is in [`crate::run`].

use serde_json::{json, Value};

use crate::chat::{send, Request};
use crate::tools;
use crate::{Config, Error, Provider, Result};

/// The most output the model may write in one step.
const MAX_TOKENS: u32 = 8192;

/// One tool call the model asked for.
#[derive(Clone, Debug, PartialEq)]
pub struct Call {
    /// The provider's id for the call, to tie the result to it.
    pub id: String,
    pub name: String,
    pub args: Value,
}

impl Call {
    /// A text argument, trimmed of nothing: file contents keep their exact spaces.
    pub fn str(&self, name: &str) -> Option<&str> {
        self.args.get(name).and_then(Value::as_str)
    }
}

/// What a tool returned for one call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Outcome {
    pub id: String,
    pub text: String,
    pub error: bool,
}

/// One entry of the conversation the agent keeps.
#[derive(Clone, Debug, PartialEq)]
pub enum Entry {
    User(String),
    Assistant { text: String, calls: Vec<Call> },
    Results(Vec<Outcome>),
}

impl Entry {
    /// About how many bytes this entry adds to a request.
    pub fn size(&self) -> usize {
        match self {
            Entry::User(t) => t.len(),
            Entry::Assistant { text, calls } => {
                text.len()
                    + calls
                        .iter()
                        .map(|c| c.args.to_string().len())
                        .sum::<usize>()
            }
            Entry::Results(r) => r.iter().map(|o| o.text.len()).sum(),
        }
    }
}

/// The model's answer to one request.
#[derive(Clone, Debug, PartialEq)]
pub struct Step {
    pub text: String,
    pub calls: Vec<Call>,
}

fn anthropic_messages(entries: &[Entry]) -> Vec<Value> {
    entries
        .iter()
        .map(|e| match e {
            Entry::User(t) => json!({ "role": "user", "content": t }),
            Entry::Assistant { text, calls } => {
                let mut blocks = Vec::new();
                if !text.trim().is_empty() {
                    blocks.push(json!({ "type": "text", "text": text }));
                }
                for c in calls {
                    blocks.push(json!({
                        "type": "tool_use", "id": c.id, "name": c.name, "input": c.args,
                    }));
                }
                json!({ "role": "assistant", "content": blocks })
            }
            Entry::Results(results) => {
                let blocks: Vec<Value> = results
                    .iter()
                    .map(|o| {
                        json!({
                            "type": "tool_result", "tool_use_id": o.id,
                            "content": o.text, "is_error": o.error,
                        })
                    })
                    .collect();
                json!({ "role": "user", "content": blocks })
            }
        })
        .collect()
}

fn openai_messages(system: &str, entries: &[Entry]) -> Vec<Value> {
    let mut out = vec![json!({ "role": "system", "content": system })];
    for e in entries {
        match e {
            Entry::User(t) => out.push(json!({ "role": "user", "content": t })),
            Entry::Assistant { text, calls } => {
                let mut m = json!({
                    "role": "assistant",
                    "content": if text.is_empty() { Value::Null } else { json!(text) },
                });
                if !calls.is_empty() {
                    m["tool_calls"] = calls
                        .iter()
                        .map(|c| {
                            json!({
                                "id": c.id, "type": "function",
                                "function": { "name": c.name, "arguments": c.args.to_string() },
                            })
                        })
                        .collect();
                }
                out.push(m);
            }
            Entry::Results(results) => {
                for o in results {
                    out.push(json!({ "role": "tool", "tool_call_id": o.id, "content": o.text }));
                }
            }
        }
    }
    out
}

/// The request for one step.
pub fn build(
    config: &Config,
    key: Option<&str>,
    system: &str,
    entries: &[Entry],
) -> Result<Request> {
    let base = config.base()?;
    let model = config.model()?.to_owned();
    if entries.is_empty() {
        return Err(Error::Setup("write something to ask first".into()));
    }
    if config.provider.needs_key() && key.is_none() {
        return Err(Error::Setup(format!(
            "add your {} key in the AI settings first",
            config.provider.name()
        )));
    }
    let specs = tools::all_specs();
    Ok(match config.provider {
        Provider::Anthropic => {
            let mut headers = vec![("anthropic-version", "2023-06-01".to_owned())];
            if let Some(k) = key {
                headers.push(("x-api-key", k.to_owned()));
            }
            let tools: Vec<Value> = specs
                .iter()
                .map(|t| {
                    json!({
                        "name": t.name, "description": t.description, "input_schema": t.schema,
                    })
                })
                .collect();
            Request {
                url: format!("{base}/v1/messages"),
                headers,
                body: json!({
                    "model": model,
                    "max_tokens": MAX_TOKENS,
                    "system": system,
                    "tools": tools,
                    "messages": anthropic_messages(entries),
                }),
            }
        }
        Provider::OpenAi | Provider::Ollama | Provider::Custom => {
            let tools: Vec<Value> = specs
                .iter()
                .map(|t| {
                    json!({
                        "type": "function",
                        "function": {
                            "name": t.name, "description": t.description,
                            "parameters": t.schema,
                        },
                    })
                })
                .collect();
            let headers = key
                .map(|k| vec![("Authorization", format!("Bearer {k}"))])
                .unwrap_or_default();
            Request {
                url: format!("{base}/chat/completions"),
                headers,
                body: json!({
                    "model": model,
                    "tools": tools,
                    "messages": openai_messages(system, entries),
                }),
            }
        }
    })
}

/// The text and the tool calls in a provider's reply.
pub fn read_step(provider: Provider, value: &Value) -> Result<Step> {
    let mut text = String::new();
    let mut calls = Vec::new();
    match provider {
        Provider::Anthropic => {
            for part in value
                .get("content")
                .and_then(Value::as_array)
                .map(Vec::as_slice)
                .unwrap_or_default()
            {
                match part.get("type").and_then(Value::as_str) {
                    Some("text") => {
                        if let Some(t) = part.get("text").and_then(Value::as_str) {
                            text.push_str(t);
                        }
                    }
                    Some("tool_use") => {
                        let name = part.get("name").and_then(Value::as_str);
                        let id = part.get("id").and_then(Value::as_str);
                        if let (Some(name), Some(id)) = (name, id) {
                            calls.push(Call {
                                id: id.to_owned(),
                                name: name.to_owned(),
                                args: part.get("input").cloned().unwrap_or(Value::Null),
                            });
                        }
                    }
                    _ => {}
                }
            }
        }
        _ => {
            let message = value
                .get("choices")
                .and_then(|c| c.get(0))
                .and_then(|c| c.get("message"));
            if let Some(t) = message
                .and_then(|m| m.get("content"))
                .and_then(Value::as_str)
            {
                text.push_str(t);
            }
            for (n, c) in message
                .and_then(|m| m.get("tool_calls"))
                .and_then(Value::as_array)
                .map(Vec::as_slice)
                .unwrap_or_default()
                .iter()
                .enumerate()
            {
                let function = c.get("function");
                let Some(name) = function.and_then(|f| f.get("name")).and_then(Value::as_str)
                else {
                    continue;
                };
                let args = match function.and_then(|f| f.get("arguments")) {
                    Some(Value::String(s)) if s.trim().is_empty() => json!({}),
                    Some(Value::String(s)) => serde_json::from_str(s).unwrap_or(Value::Null),
                    Some(other) => other.clone(),
                    None => json!({}),
                };
                calls.push(Call {
                    id: c
                        .get("id")
                        .and_then(Value::as_str)
                        .map_or_else(|| format!("call_{n}"), str::to_owned),
                    name: name.to_owned(),
                    args,
                });
            }
        }
    }
    if text.trim().is_empty() && calls.is_empty() {
        return Err(Error::Unexpected("the answer was empty".into()));
    }
    Ok(Step { text, calls })
}

/// Ask for the next step.
pub fn step(config: &Config, key: Option<&str>, system: &str, entries: &[Entry]) -> Result<Step> {
    let request = build(config, key, system, entries)?;
    let value = send(key, &request)?;
    read_step(config.provider, &value)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Vec<Entry> {
        let call = Call {
            id: "c1".into(),
            name: "read_file".into(),
            args: json!({ "path": "a.rs" }),
        };
        vec![
            Entry::User("hi".into()),
            Entry::Assistant {
                text: "looking".into(),
                calls: vec![call],
            },
            Entry::Results(vec![Outcome {
                id: "c1".into(),
                text: "fn main() {}".into(),
                error: false,
            }]),
        ]
    }

    #[test]
    fn anthropic_ties_results_to_calls() {
        let m = anthropic_messages(&sample());
        assert_eq!(m[1]["content"][1]["type"], "tool_use");
        assert_eq!(m[1]["content"][1]["id"], "c1");
        assert_eq!(m[2]["content"][0]["type"], "tool_result");
        assert_eq!(m[2]["content"][0]["tool_use_id"], "c1");
    }

    #[test]
    fn openai_ties_results_to_calls() {
        let m = openai_messages("sys", &sample());
        assert_eq!(m[0]["role"], "system");
        assert_eq!(m[2]["tool_calls"][0]["id"], "c1");
        assert_eq!(
            m[2]["tool_calls"][0]["function"]["arguments"],
            "{\"path\":\"a.rs\"}"
        );
        assert_eq!(m[3]["role"], "tool");
        assert_eq!(m[3]["tool_call_id"], "c1");
    }

    #[test]
    fn reads_anthropic_tool_use() {
        let v = json!({ "content": [
            { "type": "text", "text": "ok" },
            { "type": "tool_use", "id": "t1", "name": "search", "input": { "query": "x" } },
        ]});
        let s = read_step(Provider::Anthropic, &v).unwrap();
        assert_eq!(s.text, "ok");
        assert_eq!(s.calls[0].name, "search");
        assert_eq!(s.calls[0].str("query"), Some("x"));
    }

    #[test]
    fn reads_openai_tool_calls_and_bad_arguments() {
        let v = json!({ "choices": [{ "message": {
            "content": null,
            "tool_calls": [
                { "id": "a", "type": "function",
                  "function": { "name": "list_files", "arguments": "{\"path\":\"src\"}" } },
                { "type": "function", "function": { "name": "x", "arguments": "{nope" } },
            ],
        }}]});
        let s = read_step(Provider::OpenAi, &v).unwrap();
        assert_eq!(s.calls.len(), 2);
        assert_eq!(s.calls[0].str("path"), Some("src"));
        assert_eq!(s.calls[1].id, "call_1");
        assert_eq!(s.calls[1].args, Value::Null);
    }

    #[test]
    fn an_empty_answer_is_an_error() {
        assert!(read_step(Provider::Anthropic, &json!({ "content": [] })).is_err());
    }
}
