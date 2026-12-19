//! Which model plans the steps: the `--model` option.

use ripcord_brain::ChatModel;

const KNOWN: &str = "Use ollama:NAME, lmstudio:NAME, claude or openai:NAME.";

pub struct Chosen {
    pub model: Box<dyn ChatModel>,
    /// Who receives the text of the window, when that is not this machine.
    pub sends_screen_to: Option<String>,
}

impl Chosen {
    fn local(model: impl ChatModel + 'static) -> Self {
        Self {
            model: Box::new(model),
            sends_screen_to: None,
        }
    }

    fn remote(model: impl ChatModel + 'static, provider: &str) -> Self {
        Self {
            model: Box::new(model),
            sends_screen_to: Some(provider.to_string()),
        }
    }
}

/// Turn `ollama:qwen3:4b`, `claude`, `openai:NAME` and the like into a model.
pub fn choose(spec: &str) -> Result<Chosen, String> {
    choose_with(spec, &|name| std::env::var(name).ok())
}

fn choose_with(spec: &str, env: &dyn Fn(&str) -> Option<String>) -> Result<Chosen, String> {
    let spec = spec.trim();
    let (provider, name) = spec.split_once(':').unwrap_or((spec, ""));
    let name = name.trim();
    let named = |example: &str| {
        if name.is_empty() {
            Err(format!(
                "{provider} needs a model name, for example --model {provider}:{example}"
            ))
        } else {
            Ok(name)
        }
    };
    match provider.to_lowercase().as_str() {
        "ollama" => local::ollama(named("qwen3:4b")?),
        "lmstudio" | "lm-studio" => local::lm_studio(named("qwen3-4b")?),
        "openai" => {
            let name = named("gpt-5-mini")?;
            let key = env("OPENAI_API_KEY")
                .filter(|k| !k.trim().is_empty())
                .ok_or("openai needs your key in the OPENAI_API_KEY environment variable.")?;
            let base = env("RIPCORD_OPENAI_BASE_URL").filter(|b| !b.trim().is_empty());
            local::openai(name, key.trim(), base.as_deref())
        }
        "claude" | "anthropic" => claude::choose(name),
        _ => Err(format!("\"{spec}\" is not a model Ripcord knows. {KNOWN}")),
    }
}

/// True for addresses on this machine.
fn is_this_machine(url: &str) -> bool {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    let host = rest.split(['/', ':']).next().unwrap_or_default();
    matches!(host, "localhost" | "127.0.0.1") || rest.starts_with("[::1]")
}

#[cfg(feature = "local-models")]
mod local {
    use super::{is_this_machine, Chosen};
    use ripcord_brain::providers::openai_compat::{OpenAiCompat, TokenField};

    const OPENAI: &str = "https://api.openai.com/v1";

    pub fn ollama(name: &str) -> Result<Chosen, String> {
        Ok(Chosen::local(OpenAiCompat::ollama(name)))
    }

    pub fn lm_studio(name: &str) -> Result<Chosen, String> {
        Ok(Chosen::local(OpenAiCompat::lm_studio(name)))
    }

    pub fn openai(name: &str, key: &str, base: Option<&str>) -> Result<Chosen, String> {
        let base = base.unwrap_or(OPENAI).trim_end_matches('/');
        if base.starts_with("https://") && !cfg!(feature = "openai") {
            return Err("This build of ripcord cannot reach HTTPS model servers.".into());
        }
        // OpenAI's own API renamed the token limit. Servers that copy the API kept the old name.
        let field = if base == OPENAI {
            TokenField::MaxCompletionTokens
        } else {
            TokenField::MaxTokens
        };
        let model = OpenAiCompat::new(base, name)
            .with_api_key(key)
            .with_token_field(field);
        Ok(if is_this_machine(base) {
            Chosen::local(model)
        } else if base == OPENAI {
            Chosen::remote(model, "OpenAI")
        } else {
            Chosen::remote(model, base)
        })
    }
}

#[cfg(not(feature = "local-models"))]
mod local {
    use super::Chosen;

    const MISSING: &str = "This build of ripcord was made without support for OpenAI-compatible servers.";

    pub fn ollama(_: &str) -> Result<Chosen, String> {
        Err(MISSING.into())
    }

    pub fn lm_studio(_: &str) -> Result<Chosen, String> {
        Err(MISSING.into())
    }

    pub fn openai(_: &str, _: &str, _: Option<&str>) -> Result<Chosen, String> {
        Err(MISSING.into())
    }
}

#[cfg(feature = "claude")]
mod claude {
    use super::Chosen;
    use ripcord_brain::providers::anthropic::{
        AnthropicConfig, AnthropicModel, CLAUDE_FABLE, CLAUDE_HAIKU, CLAUDE_OPUS, CLAUDE_SONNET,
        DEFAULT_MODEL,
    };

    /// `claude` alone is the default model. A family name picks the current model of that family,
    /// and anything else is passed on as a full model id.
    pub fn choose(name: &str) -> Result<Chosen, String> {
        let model = match name.to_lowercase().as_str() {
            "" => DEFAULT_MODEL,
            "opus" => CLAUDE_OPUS,
            "sonnet" => CLAUDE_SONNET,
            "haiku" => CLAUDE_HAIKU,
            "fable" => CLAUDE_FABLE,
            _ => name,
        };
        Ok(Chosen::remote(
            AnthropicModel::new(AnthropicConfig::new(model)),
            "Anthropic",
        ))
    }
}

#[cfg(not(feature = "claude"))]
mod claude {
    use super::Chosen;

    pub fn choose(_: &str) -> Result<Chosen, String> {
        Err("This build of ripcord was made without Claude support.".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pick(spec: &str, env: &[(&str, &str)]) -> Result<(String, Option<String>), String> {
        let env = |name: &str| env.iter().find(|(k, _)| *k == name).map(|(_, v)| v.to_string());
        choose_with(spec, &env).map(|c| (c.model.name(), c.sends_screen_to))
    }

    #[test]
    fn unknown_or_incomplete_names_say_what_to_write() {
        assert!(pick("gpt", &[]).unwrap_err().contains("ollama:NAME"));
        assert!(pick("ollama", &[])
            .unwrap_err()
            .contains("--model ollama:qwen3:4b"));
        assert!(pick("openai:", &[]).unwrap_err().contains("needs a model name"));
    }

    #[cfg(feature = "local-models")]
    #[test]
    fn local_models_keep_the_screen_on_this_machine() {
        // The model name itself may contain a colon.
        assert_eq!(
            pick("ollama:qwen3:4b", &[]),
            Ok(("openai-compat/qwen3:4b".into(), None))
        );
        assert_eq!(
            pick("LMStudio:phi-4", &[]),
            Ok(("openai-compat/phi-4".into(), None))
        );
    }

    #[cfg(feature = "local-models")]
    #[test]
    fn openai_needs_a_key_and_says_where_the_screen_goes() {
        assert!(pick("openai:gpt-5-mini", &[])
            .unwrap_err()
            .contains("OPENAI_API_KEY"));
        let own_server = [
            ("OPENAI_API_KEY", "k"),
            ("RIPCORD_OPENAI_BASE_URL", "http://localhost:8000/v1/"),
        ];
        assert_eq!(pick("openai:local", &own_server).unwrap().1, None);
        let elsewhere = [
            ("OPENAI_API_KEY", "k"),
            ("RIPCORD_OPENAI_BASE_URL", "http://10.0.0.7:8000/v1"),
        ];
        assert_eq!(
            pick("openai:m", &elsewhere).unwrap().1.as_deref(),
            Some("http://10.0.0.7:8000/v1")
        );
    }

    #[cfg(feature = "openai")]
    #[test]
    fn openai_itself_is_named() {
        let key = [("OPENAI_API_KEY", "k")];
        assert_eq!(
            pick("openai:gpt-5-mini", &key),
            Ok(("openai-compat/gpt-5-mini".into(), Some("OpenAI".into())))
        );
    }

    #[cfg(feature = "claude")]
    #[test]
    fn claude_has_a_default_and_family_names() {
        let anthropic = Some("Anthropic".to_string());
        assert_eq!(
            pick("claude", &[]),
            Ok(("anthropic/claude-opus-5-5".into(), anthropic.clone()))
        );
        assert_eq!(
            pick("claude:haiku", &[]),
            Ok(("anthropic/claude-haiku-5-5".into(), anthropic.clone()))
        );
        assert_eq!(
            pick("anthropic:claude-sonnet-5-5", &[]),
            Ok(("anthropic/claude-sonnet-5-5".into(), anthropic))
        );
    }

    #[test]
    fn this_machine_is_recognised() {
        assert!(is_this_machine("http://localhost:11434/v1"));
        assert!(is_this_machine("http://127.0.0.1:1234/v1"));
        assert!(is_this_machine("http://[::1]:8080/v1"));
        assert!(!is_this_machine("https://api.openai.com/v1"));
        assert!(!is_this_machine("http://localhost.example.com/v1"));
        assert!(!is_this_machine("http://[2001:db8::1]:8080/v1"));
    }
}
