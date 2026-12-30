//! An AI server on this Mac or in the user's network, by the chat API of OpenAI that Ollama,
//! LM Studio, llama.cpp and most others share.

use std::io::{BufRead as _, BufReader};
use std::thread;
use std::time::Duration;

use serde_json::{Value, json};

use super::super::session::Model;

/// Where servers listen unless told otherwise: Ollama, LM Studio, llama.cpp and MLX, vLLM,
/// and Jan. The first that answers with models is used.
const USUAL: &[u16] = &[11434, 1234, 8080, 8000, 1337];

/// The most of an answer's error that is read.
const ERROR: u64 = 64 * 1024;

#[derive(Debug, Clone, PartialEq)]
pub struct Server {
    /// The address before `/v1`.
    base: String,
    /// Ollama cuts a chat that is too long and says nothing, so it is asked by its own API,
    /// which can be told not to.
    ollama: bool,
    pub models: Vec<Model>,
}

/// The least context, in tokens, that the assistant asks Ollama for. Ollama gives 4,096 on a
/// Mac with little memory, and the instructions with the tools take about half of that.
const ROOM: u64 = 16 * 1024;

/// The address the user gave, without what the API adds to it.
fn base(address: &str) -> String {
    let address = address.trim().trim_end_matches('/');
    let address = address.strip_suffix("/v1").unwrap_or(address);
    match address.contains("://") {
        true => address.into(),
        false => format!("http://{address}"),
    }
}

/// The host that messages go to, or None when it is this Mac.
pub fn elsewhere(address: &str) -> Option<String> {
    if address.trim().is_empty() {
        return None;
    }
    let address = base(address);
    let Ok(url) = url::Url::parse(&address) else {
        return Some(address);
    };
    let here = match url.host() {
        Some(url::Host::Domain(name)) => name == "localhost",
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        None => false,
    };
    (!here).then(|| url.host_str().unwrap_or(&address).to_string())
}

fn agent(whole: Option<Duration>) -> ureq::Agent {
    ureq::Agent::config_builder()
        .user_agent("beamarium")
        .http_status_as_error(false)
        // What is said goes to the address the user chose, and nowhere else.
        .max_redirects(0)
        .proxy(None)
        .timeout_connect(Some(Duration::from_secs(5)))
        .timeout_global(whole)
        .build()
        .into()
}

impl Server {
    /// The server at `address`, or the first one found on this Mac when that is empty.
    pub fn find(address: &str) -> Result<Server, String> {
        if !address.trim().is_empty() {
            return Server::ask(base(address), Duration::from_secs(10));
        }
        let asked: Vec<_> = USUAL
            .iter()
            .map(|port| {
                let base = format!("http://127.0.0.1:{port}");
                thread::spawn(move || Server::ask(base, Duration::from_secs(3)))
            })
            .collect();
        let answers: Vec<_> = asked.into_iter().filter_map(|t| t.join().ok()).collect();
        let found = answers.into_iter().flatten().next();
        found.ok_or_else(|| {
            "No local AI server with a model was found on this Mac. Start Ollama, LM Studio's \
             server or llama-server with a model, or give its address in Settings, under \
             Assistant."
                .into()
        })
    }

    fn ask(base: String, wait: Duration) -> Result<Server, String> {
        let answer = agent(Some(wait)).get(format!("{base}/v1/models")).call();
        let mut answer = answer.map_err(|e| format!("No AI server answers at {base}: {e}"))?;
        let body = answer.body_mut().read_to_string();
        let body = body.map_err(|e| format!("The server at {base} broke off: {e}"))?;
        if !answer.status().is_success() {
            return Err(format!(
                "The server at {base} answered {}: {}",
                answer.status(),
                reason(&body)
            ));
        }
        let body: Value = serde_json::from_str(&body).unwrap_or_default();
        let models: Vec<_> = body["data"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|model| model["id"].as_str())
            // These turn text into numbers, and cannot chat.
            .filter(|id| !id.to_lowercase().contains("embed"))
            .map(|id| Model {
                id: id.into(),
                // llama.cpp may give the whole path of the file.
                name: id
                    .rsplit('/')
                    .next()
                    .unwrap_or(id)
                    .trim_end_matches(".gguf")
                    .into(),
                more: false,
            })
            .collect();
        if models.is_empty() {
            return Err(format!("The server at {base} has no chat model."));
        }
        let ollama = get(&format!("{base}/api/version"), wait)["version"].is_string();
        Ok(Server {
            base,
            ollama,
            models,
        })
    }

    /// The context to ask Ollama for, or None to leave it as the user set it. Ollama only
    /// tells it of a model that is loaded, so this loads the model first.
    fn room(&self, model: &str) -> Option<u64> {
        let loaded = || {
            let answer = get(&format!("{}/api/ps", self.base), Duration::from_secs(5));
            context_of(&answer, model)
        };
        let context = loaded().or_else(|| {
            let body = json!({"model": model, "stream": false}).to_string();
            let load = agent(None).post(format!("{}/api/generate", self.base));
            load.content_type("application/json").send(body).ok()?;
            loaded()
        })?;
        // One that is loaded with this much may be so because it was asked for here.
        (context <= ROOM).then_some(ROOM)
    }

    /// Asks for the next reply and gives each piece of it to `on_piece`, which says whether
    /// to go on.
    pub fn chat(
        &self,
        model: &str,
        messages: &[Value],
        tools: &[Value],
        mut on_piece: impl FnMut(Value) -> bool,
    ) -> Result<(), String> {
        let mut body = json!({"model": model, "messages": messages, "stream": true});
        let mut path = "/v1/chat/completions";
        if self.ollama {
            path = "/api/chat";
            body["messages"] = json!(for_ollama(messages));
            body["truncate"] = json!(false);
            if let Some(room) = self.room(model) {
                body["options"] = json!({"num_ctx": room});
            }
        }
        if !tools.is_empty() {
            body["tools"] = json!(tools);
        }
        // A large prompt can take a slow model minutes, so nothing limits the whole.
        let sent = agent(None)
            .post(format!("{}{path}", self.base))
            .content_type("application/json")
            .send(body.to_string());
        let mut answer =
            sent.map_err(|e| format!("The AI server at {} did not answer: {e}", self.base))?;
        if !answer.status().is_success() {
            let body = answer.body_mut().with_config().limit(ERROR);
            let body = body.read_to_string().unwrap_or_default();
            return Err(match reason(&body) {
                why if why.is_empty() => format!("The AI server answered {}.", answer.status()),
                why => why,
            });
        }
        for line in BufReader::new(answer.body_mut().as_reader()).lines() {
            let line = line.map_err(|e| format!("The AI server broke off: {e}"))?;
            let data = match self.ollama {
                true => Some(line.as_str()),
                false => line.strip_prefix("data:").map(str::trim),
            };
            let Some(data) = data else {
                continue;
            };
            if data == "[DONE]" {
                break;
            }
            let Ok(piece) = serde_json::from_str::<Value>(data) else {
                continue;
            };
            if !piece["error"].is_null() {
                return Err(reason(data));
            }
            let piece = match self.ollama {
                true => from_ollama(&piece),
                false => piece,
            };
            if !on_piece(piece) {
                break;
            }
        }
        Ok(())
    }
}

/// The JSON at `url`, or null when there is none.
fn get(url: &str, wait: Duration) -> Value {
    let answer = agent(Some(wait)).get(url).call().ok();
    let body = answer.and_then(|mut answer| answer.body_mut().read_to_string().ok());
    serde_json::from_str(&body.unwrap_or_default()).unwrap_or_default()
}

/// The context that a model is loaded with, from Ollama's list of the loaded ones.
fn context_of(loaded: &Value, model: &str) -> Option<u64> {
    let models = loaded["models"].as_array()?;
    let model = models.iter().find(|m| m["model"] == model)?;
    model["context_length"].as_u64()
}

/// A chat as Ollama's own API has it: arguments are objects, a result names its tool, and
/// the thinking has another name.
fn for_ollama(messages: &[Value]) -> Vec<Value> {
    let mut messages = messages.to_vec();
    let mut names = Vec::new();
    for message in &mut messages {
        let calls = message.get_mut("tool_calls").and_then(Value::as_array_mut);
        for call in calls.into_iter().flatten() {
            let function = &mut call["function"];
            let arguments = function["arguments"].as_str().unwrap_or_default();
            function["arguments"] = serde_json::from_str(arguments).unwrap_or(json!({}));
            names.push((call["id"].clone(), call["function"]["name"].clone()));
        }
        let called = names.iter().rfind(|(id, _)| *id == message["tool_call_id"]);
        if let Some((_, name)) = called {
            message["tool_name"] = name.clone();
        }
        if let Some(message) = message.as_object_mut()
            && let Some(thinking) = message.remove("reasoning")
        {
            message.insert("thinking".into(), thinking);
        }
    }
    messages
}

/// A piece of Ollama's reply in the form that all other servers have.
fn from_ollama(piece: &Value) -> Value {
    let message = &piece["message"];
    let calls = message["tool_calls"].as_array().into_iter().flatten();
    // Each call comes whole. A number would only say which pieces belong together.
    let calls: Vec<_> = calls
        .map(|call| json!({"function": call["function"]}))
        .collect();
    json!({"choices": [{
        "delta": {
            "content": message["content"],
            "reasoning": message["thinking"],
            "tool_calls": calls,
        },
        "finish_reason": piece["done_reason"],
    }]})
}

/// What an error says, in any of the forms servers give it.
fn reason(body: &str) -> String {
    let json: Value = serde_json::from_str(body).unwrap_or_default();
    let error = &json["error"];
    let said = [&error["message"], error, &json["message"], &json["detail"]];
    let said = said.into_iter().find_map(Value::as_str);
    said.unwrap_or(body).trim().chars().take(1_000).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_is_taken_as_people_write_it() {
        for given in ["localhost:1234", " http://localhost:1234/v1/ "] {
            assert_eq!(base(given), "http://localhost:1234");
        }
        assert_eq!(base("https://ai.lan/v1"), "https://ai.lan");
    }

    #[test]
    fn only_another_computer_is_named() {
        for here in ["", "localhost:1", "127.0.0.1:1/v1", "http://[::1]:1"] {
            assert_eq!(elsewhere(here), None, "{here}");
        }
        assert_eq!(elsewhere("ai.lan:1").as_deref(), Some("ai.lan"));
        assert_eq!(
            elsewhere("localhost.example.com").as_deref(),
            Some("localhost.example.com")
        );
    }

    #[test]
    fn ollama_gets_a_chat_in_its_own_form() {
        let call = json!({"id": "call-1", "type": "function",
                          "function": {"name": "Read", "arguments": "{\"a\":1}"}});
        let sent = for_ollama(&[
            json!({"role": "user", "content": "go"}),
            json!({"role": "assistant", "content": "", "reasoning": "so", "tool_calls": [call]}),
            json!({"role": "tool", "tool_call_id": "call-1", "content": "x"}),
        ]);
        assert_eq!(sent[0], json!({"role": "user", "content": "go"}));
        assert_eq!(sent[1]["thinking"], "so");
        assert!(sent[1].get("reasoning").is_none());
        let arguments = &sent[1]["tool_calls"][0]["function"]["arguments"];
        assert_eq!(*arguments, json!({"a": 1}));
        assert_eq!(sent[2]["tool_name"], "Read");
    }

    #[test]
    fn a_piece_of_ollama_reads_as_any_other() {
        let piece = from_ollama(&json!({
            "message": {"content": "a", "thinking": "b", "tool_calls": [
                {"id": "x", "function": {"index": 0, "name": "Read", "arguments": {}}}]},
            "done": true, "done_reason": "length"}));
        let choice = &piece["choices"][0];
        assert_eq!(choice["finish_reason"], "length");
        assert_eq!(choice["delta"]["content"], "a");
        assert_eq!(choice["delta"]["reasoning"], "b");
        assert_eq!(choice["delta"]["tool_calls"][0]["function"]["name"], "Read");
    }

    #[test]
    fn a_loaded_model_tells_its_context() {
        let loaded = json!({"models": [{"model": "a", "context_length": 4096}]});
        assert_eq!(context_of(&loaded, "a"), Some(4096));
        assert_eq!(context_of(&loaded, "b"), None);
        assert_eq!(context_of(&Value::Null, "a"), None);
    }

    #[test]
    fn an_error_is_read_in_each_form() {
        for body in [
            r#"{"error":{"message":"no"}}"#,
            r#"{"error":"no"}"#,
            r#"{"detail":"no"}"#,
            "no\n",
        ] {
            assert_eq!(reason(body), "no");
        }
    }
}
