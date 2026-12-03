//! second_opinion: one turn on another model family, by running the
//! `ask-claude` binary as a one shot, the way the agent tools run it. The
//! binary is the one implementation of both API shapes (`-p anthropic`,
//! the Messages API, and `-p openai`, chat completions at any base URL),
//! so this module only decides what a call may choose and builds the
//! command line.
//!
//! A call chooses the provider, the model and the prompt. Where the turn
//! goes and the key it carries are the server's environment, inherited by
//! the child (`OPENAI_BASE_URL`, `OPENAI_API_KEY`, `ANTHROPIC_BASE_URL`,
//! `ANTHROPIC_API_KEY`): a base URL from a call would send the server's key
//! wherever the call says.

/// The providers the binary speaks, in the order a refusal names them.
pub const PROVIDERS: [&str; 2] = ["openai", "anthropic"];

/// The provider a turn goes to: `openai` when the call names none, since
/// the point is a model family other than the one asking.
pub fn provider(name: Option<&str>) -> Result<&str, String> {
    match name {
        None => Ok(PROVIDERS[0]),
        Some(name) => PROVIDERS
            .into_iter()
            .find(|known| *known == name)
            .ok_or_else(|| format!("provider must be {}, got: {name:?}", PROVIDERS.join(" or "))),
    }
}

/// The model a call names, or why not. None is the binary's choice
/// (`OPENAI_MODEL` for `-p openai`, else `-m`'s default). An empty name is
/// refused rather than sent: the API would refuse it after a request.
pub fn model(name: Option<&str>) -> Result<Option<&str>, String> {
    match name {
        Some("") => Err("model is empty: name one, or leave it out".into()),
        other => Ok(other),
    }
}

/// `-p <provider> [--model=<model>] -- <prompt>`. The model is one argument
/// joined to its flag, so a model that starts with `-` is still a model;
/// the prompt comes after `--` for the same reason.
pub fn args(provider: &str, model: Option<&str>, prompt: &str) -> Vec<String> {
    let mut args = vec!["-p".to_string(), provider.to_string()];
    if let Some(model) = model {
        args.push(format!("--model={model}"));
    }
    args.extend(["--".to_string(), prompt.to_string()]);
    args
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_provider_is_openai_unless_the_call_names_one_the_binary_speaks() {
        assert_eq!(provider(None), Ok("openai"));
        assert_eq!(provider(Some("anthropic")), Ok("anthropic"));
        for bad in ["", "venice", "OpenAI", "openai ", "-p"] {
            assert!(provider(Some(bad)).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn a_model_is_any_name_but_an_empty_one() {
        assert_eq!(model(None), Ok(None));
        assert_eq!(model(Some("gpt-4.1-mini")), Ok(Some("gpt-4.1-mini")));
        assert!(model(Some("")).is_err());
    }

    #[test]
    fn the_model_is_joined_to_its_flag_and_the_prompt_comes_last() {
        assert_eq!(
            args("openai", Some("--base-url=x"), "--help"),
            ["-p", "openai", "--model=--base-url=x", "--", "--help"]
        );
        assert_eq!(
            args("anthropic", None, "hi"),
            ["-p", "anthropic", "--", "hi"]
        );
    }
}
