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
    pub models: Vec<Model>,
}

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
        match models.is_empty() {
            true => Err(format!("The server at {base} has no chat model.")),
            false => Ok(Server { base, models }),
        }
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
        if !tools.is_empty() {
            body["tools"] = json!(tools);
        }
        // A large prompt can take a slow model minutes, so nothing limits the whole.
        let sent = agent(None)
            .post(format!("{}/v1/chat/completions", self.base))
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
            let Some(data) = line.strip_prefix("data:").map(str::trim) else {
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
            if !on_piece(piece) {
                break;
            }
        }
        Ok(())
    }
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
