//! Profile routing and budgets (M10.3): one agent `base3`, the endpoint from the profile env
//! (`SAENGHARNESS_LLM_BASE_URL` / `SAENGHARNESS_LLM_API_KEY`), the context window from
//! `SAENGHARNESS_CONTEXT_TOKENS`.

use std::collections::HashMap;

use harness::agent;
use harness::compact::{self, DEFAULT_CONTEXT_TOKENS};
use harness::run::{API_KEY_ENV, BASE_URL_ENV, EFFORT_ENV, client_config};

fn env(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> + use<> {
    let map: HashMap<String, String> = pairs
        .iter()
        .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
        .collect();
    move |key| map.get(key).cloned()
}

#[test]
fn context_tokens_sets_the_window_and_unset_zero_or_junk_keeps_the_default() {
    let budget = compact::model_budget(&env(&[("SAENGHARNESS_CONTEXT_TOKENS", "160000")]));
    assert_eq!(budget.max_context, 160_000);
    // 5% and 12.5% of the window, whole thousands.
    assert_eq!(budget.assistant_tool_budget, 8_000);
    assert_eq!(budget.user_budget, 20_000);
    for junk in ["", "0", "abc", "-5"] {
        let e = env(&[("SAENGHARNESS_CONTEXT_TOKENS", junk)]);
        assert_eq!(
            compact::model_budget(&e).max_context,
            DEFAULT_CONTEXT_TOKENS,
            "{junk:?}"
        );
    }
    assert_eq!(
        compact::model_budget(&env(&[])).max_context,
        DEFAULT_CONTEXT_TOKENS
    );
}

#[test]
fn retired_budget_envs_are_ignored() {
    let e = env(&[
        ("LOCAL_MODEL_MAX_CONTEXT_TOKENS", "1000"),
        ("HOSTED_MODEL_MAX_CONTEXT_TOKENS", "1000"),
    ]);
    assert_eq!(
        compact::model_budget(&e).max_context,
        DEFAULT_CONTEXT_TOKENS
    );
}

#[test]
fn base_url_is_required_and_the_model_goes_as_is() {
    let err = client_config("glm-5.3", &env(&[])).unwrap_err();
    assert!(err.contains(BASE_URL_ENV), "{err}");
    let config = client_config(
        "qwen/qwen3",
        &env(&[
            (BASE_URL_ENV, "https://api.z.ai/api/paas/v4"),
            (API_KEY_ENV, "k"),
        ]),
    )
    .unwrap();
    assert_eq!(config.url, "https://api.z.ai/api/paas/v4/chat/completions");
    assert_eq!(config.model, "qwen/qwen3");
    assert_eq!(config.api_key.as_deref(), Some("k"));
    assert_eq!(config.extra_body, None);
}

#[test]
fn effort_env_goes_to_the_body_as_reasoning_effort_and_blank_sends_none() {
    let base = (BASE_URL_ENV, "https://api.deepseek.com");
    let config = client_config("deepseek-v4-flash", &env(&[base, (EFFORT_ENV, "high")])).unwrap();
    assert_eq!(
        config.extra_body,
        serde_json::json!({"reasoning_effort": "high"})
            .as_object()
            .cloned()
    );
    for blank in ["", "  "] {
        let config = client_config("m", &env(&[base, (EFFORT_ENV, blank)])).unwrap();
        assert_eq!(config.extra_body, None, "{blank:?}");
    }
}

#[test]
fn max_output_tokens_sets_the_max_tokens_cap_and_unset_zero_or_junk_keeps_the_default() {
    let base = (BASE_URL_ENV, "https://api.deepseek.com");
    let config = client_config(
        "m",
        &env(&[base, ("SAENGHARNESS_MAX_OUTPUT_TOKENS", "384000")]),
    )
    .unwrap();
    assert_eq!(config.guards.max_tokens, 384_000);
    assert_eq!(config.guards.nonstream_max_tokens, 384_000);
    let default = common::llm::GuardLimits::default();
    for junk in ["", "0", "abc", "-5"] {
        let e = env(&[base, ("SAENGHARNESS_MAX_OUTPUT_TOKENS", junk)]);
        let config = client_config("m", &e).unwrap();
        assert_eq!(config.guards.max_tokens, default.max_tokens, "{junk:?}");
    }
}

#[test]
fn blank_api_key_sends_no_header() {
    for key in [None, Some(""), Some("  ")] {
        let mut pairs = vec![(BASE_URL_ENV, "http://10.0.0.5:18080")];
        if let Some(k) = key {
            pairs.push((API_KEY_ENV, k));
        }
        let config = client_config("default", &env(&pairs)).unwrap();
        assert_eq!(config.url, "http://10.0.0.5:18080/chat/completions");
        assert_eq!(config.api_key, None, "{key:?}");
    }
}

#[test]
fn retired_provider_envs_are_not_read() {
    let e = env(&[
        ("DEEPSEEK_API_KEY", "k"),
        ("LLAMACPP_BASE_URL", "http://10.0.0.5:18080"),
    ]);
    let err = client_config("deepseek-v4-flash", &e).unwrap_err();
    assert!(err.contains(BASE_URL_ENV), "{err}");
}

#[test]
fn base3_browser_and_the_roles_are_bundled_and_the_default_model_is_a_bare_id() {
    for role in harness::roles::Role::ALL {
        assert_eq!(agent::resolve(role.id(), None).unwrap().id, role.id());
    }
    let base3 = agent::resolve("base3", None).unwrap();
    assert_eq!(base3.model, "deepseek-flash");
    assert_eq!(
        agent::resolve("base3", Some("glm-5.3")).unwrap().model,
        "glm-5.3"
    );
    for retired in ["base3-free-llamacpp", "base3-free-openai-compat"] {
        let err = agent::resolve(retired, None).unwrap_err();
        assert!(err.contains("not found"), "{retired}: {err}");
    }
}

/// LLM idle timeout from the process env: `LLM_IDLE_TIMEOUT_SECONDS`, a positive integer,
/// else 280 s.
#[test]
fn idle_timeout_comes_from_llm_idle_timeout_seconds() {
    let idle = |value: Option<&str>| {
        let mut pairs = vec![(BASE_URL_ENV, "https://api.deepseek.com")];
        if let Some(v) = value {
            pairs.push(("LLM_IDLE_TIMEOUT_SECONDS", v));
        }
        client_config("deepseek-v4-flash", &env(&pairs))
            .unwrap()
            .guards
            .idle_timeout
    };
    let default = std::time::Duration::from_secs(280);
    assert_eq!(idle(Some("2")), std::time::Duration::from_secs(2));
    assert_eq!(idle(Some(" 7 ")), std::time::Duration::from_secs(7));
    for junk in ["", "0", "-3", "1.5", "abc"] {
        assert_eq!(idle(Some(junk)), default, "{junk:?}");
    }
    assert_eq!(idle(None), default);
}
