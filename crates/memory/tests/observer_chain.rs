//! Observer chain: link fallback order, pause timing, ask-once-then-drop, retries, skip
//! list, settings. Fake links and a fake clock; no process or network.

use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use memory::observer::{
    Clock, FailureKind, Link, LinkFailure, LinkId, ObserveRequest, Observer, ObserverConfig,
    ObserverError, Outcome, SummaryRequest, ToolEvent, chain_specs,
};

const OBS: &str = "<observation><type>discovery</type><title>found it</title></observation>";
const SUMMARY: &str = "<summary><request>r</request><learned>l</learned></summary>";

type Reply = Result<String, LinkFailure>;

struct FakeLink {
    id: LinkId,
    replies: Mutex<VecDeque<Option<Reply>>>,
    calls: Mutex<Vec<(String, String)>>,
}

impl FakeLink {
    /// `None` in the script = hang forever (timeout path).
    fn new(id: LinkId, script: Vec<Option<Reply>>) -> Arc<Self> {
        Arc::new(Self {
            id,
            replies: Mutex::new(script.into()),
            calls: Mutex::new(Vec::new()),
        })
    }
    fn calls(&self) -> usize {
        self.calls.lock().unwrap().len()
    }
    fn last_user(&self) -> String {
        self.calls.lock().unwrap().last().unwrap().1.clone()
    }
    fn last_system(&self) -> String {
        self.calls.lock().unwrap().last().unwrap().0.clone()
    }
}

struct Shared(Arc<FakeLink>);

impl Link for Shared {
    fn id(&self) -> LinkId {
        self.0.id
    }
    fn call<'a>(
        &'a self,
        system: &'a str,
        user: &'a str,
    ) -> Pin<Box<dyn Future<Output = Reply> + Send + 'a>> {
        self.0
            .calls
            .lock()
            .unwrap()
            .push((system.to_string(), user.to_string()));
        let next = self.0.replies.lock().unwrap().pop_front();
        Box::pin(async move {
            match next {
                Some(Some(reply)) => reply,
                Some(None) => std::future::pending().await,
                None => Err(fail(FailureKind::Other, "script exhausted")),
            }
        })
    }
}

struct FakeClock(Mutex<Instant>);

impl FakeClock {
    fn advance(&self, d: Duration) {
        *self.0.lock().unwrap() += d;
    }
}

impl Clock for FakeClock {
    fn now(&self) -> Instant {
        *self.0.lock().unwrap()
    }
}

fn fail(kind: FailureKind, message: &str) -> LinkFailure {
    LinkFailure {
        kind,
        message: message.to_string(),
    }
}

fn ok(s: &str) -> Option<Reply> {
    Some(Ok(s.to_string()))
}

fn err(kind: FailureKind) -> Option<Reply> {
    Some(Err(fail(kind, "boom")))
}

fn config() -> ObserverConfig {
    ObserverConfig {
        skip_tools: vec!["TodoWrite".to_string()],
        llm_timeout: Duration::from_secs(180),
        retries: 2,
        retry_delay: Duration::from_secs(2),
        max_output_tokens: 4096,
    }
}

fn observer(links: &[&Arc<FakeLink>]) -> (Observer, Arc<FakeClock>) {
    let clock = Arc::new(FakeClock(Mutex::new(Instant::now())));
    let boxed: Vec<Box<dyn Link>> = links
        .iter()
        .map(|l| Box::new(Shared(Arc::clone(l))) as Box<dyn Link>)
        .collect();
    (Observer::new(boxed, clock.clone(), config()), clock)
}

fn request(tool: &str) -> ObserveRequest {
    ObserveRequest {
        user_prompt: "fix the parser".to_string(),
        prompt_number: 1,
        prior_context: String::new(),
        event: ToolEvent {
            tool_name: tool.to_string(),
            tool_input: r#"{"cmd":"ls"}"#.to_string(),
            tool_output: r#"{"output":"a.rs"}"#.to_string(),
            created_at_epoch_ms: 1_790_000_000_000,
            cwd: None,
        },
    }
}

fn summary_request() -> SummaryRequest {
    SummaryRequest {
        user_prompt: "fix the parser".to_string(),
        prompt_number: 2,
        prior_context: String::new(),
        last_assistant_message: "Fixed the parser.".to_string(),
    }
}

fn answered_by(outcome: Outcome) -> LinkId {
    match outcome {
        Outcome::Parsed { link, .. } => link,
        other => panic!("expected parsed, got {other:?}"),
    }
}

fn three(
    a: Vec<Option<Reply>>,
    b: Vec<Option<Reply>>,
    c: Vec<Option<Reply>>,
) -> (Arc<FakeLink>, Arc<FakeLink>, Arc<FakeLink>) {
    (
        FakeLink::new(LinkId::Claude, a),
        FakeLink::new(LinkId::DeepSeek, b),
        FakeLink::new(LinkId::Zai, c),
    )
}

#[tokio::test(start_paused = true)]
async fn first_link_answers() {
    let (a, b, c) = three(vec![ok(OBS)], vec![], vec![]);
    let (obs, _) = observer(&[&a, &b, &c]);
    let out = obs.observe(&request("Bash")).await.unwrap();
    let Outcome::Parsed { parsed, link } = out else {
        panic!("expected parsed")
    };
    assert_eq!(link, LinkId::Claude);
    assert_eq!(parsed.observations[0].title.as_deref(), Some("found it"));
    assert_eq!((a.calls(), b.calls(), c.calls()), (1, 0, 0));
    // system = framing instructions, user = request block + the event
    assert!(!a.last_system().contains("<user_request>"));
    assert!(a.last_system().contains("<observation>"));
    assert!(a.last_user().starts_with(
        "<observed_from_primary_session>\n  <user_request>fix the parser</user_request>"
    ));
    assert!(
        a.last_user()
            .contains("<what_happened>Bash</what_happened>")
    );
}

#[tokio::test(start_paused = true)]
async fn falls_back_in_order_and_holds() {
    let (a, b, c) = three(
        vec![err(FailureKind::Auth)],
        vec![err(FailureKind::Quota)],
        vec![ok(OBS)],
    );
    let (obs, clock) = observer(&[&a, &b, &c]);
    let t0 = clock.now();
    assert_eq!(
        answered_by(obs.observe(&request("Bash")).await.unwrap()),
        LinkId::Zai
    );
    assert_eq!(
        obs.held_until(LinkId::Claude),
        Some(t0 + Duration::from_secs(15 * 60))
    );
    assert_eq!(
        obs.held_until(LinkId::DeepSeek),
        Some(t0 + Duration::from_secs(5 * 60))
    );
    assert_eq!(obs.held_until(LinkId::Zai), None);
}

#[tokio::test(start_paused = true)]
async fn held_link_is_skipped_until_expiry() {
    let (a, b, c) = three(
        vec![err(FailureKind::Other), ok(OBS)],
        vec![ok(OBS), ok(OBS)],
        vec![],
    );
    let (obs, clock) = observer(&[&a, &b, &c]);
    assert_eq!(
        answered_by(obs.observe(&request("Bash")).await.unwrap()),
        LinkId::DeepSeek
    );
    clock.advance(Duration::from_secs(5 * 60 - 1));
    assert_eq!(
        answered_by(obs.observe(&request("Bash")).await.unwrap()),
        LinkId::DeepSeek
    );
    assert_eq!(a.calls(), 1);
    clock.advance(Duration::from_secs(1));
    assert_eq!(
        answered_by(obs.observe(&request("Bash")).await.unwrap()),
        LinkId::Claude
    );
    assert_eq!(obs.held_until(LinkId::Claude), None);
}

#[tokio::test(start_paused = true)]
async fn context_overflow_moves_on_without_hold() {
    let (a, b, c) = three(
        vec![err(FailureKind::ContextOverflow)],
        vec![ok(OBS)],
        vec![],
    );
    let (obs, _) = observer(&[&a, &b, &c]);
    assert_eq!(
        answered_by(obs.observe(&request("Bash")).await.unwrap()),
        LinkId::DeepSeek
    );
    assert_eq!(obs.held_until(LinkId::Claude), None);
}

#[tokio::test(start_paused = true)]
async fn prose_failure_reply_counts_as_link_failure() {
    let (a, b, c) = three(
        vec![ok("Not logged in · Please run /login")],
        vec![ok(OBS)],
        vec![],
    );
    let (obs, clock) = observer(&[&a, &b, &c]);
    let t0 = clock.now();
    assert_eq!(
        answered_by(obs.observe(&request("Bash")).await.unwrap()),
        LinkId::DeepSeek
    );
    assert_eq!(a.calls(), 1);
    assert_eq!(
        obs.held_until(LinkId::Claude),
        Some(t0 + Duration::from_secs(15 * 60))
    );
}

#[tokio::test(start_paused = true)]
async fn transport_retries_twice_then_falls_back() {
    let (a, b, c) = three(
        vec![
            err(FailureKind::Transport),
            err(FailureKind::Transport),
            err(FailureKind::Transport),
        ],
        vec![ok(OBS)],
        vec![],
    );
    let (obs, _) = observer(&[&a, &b, &c]);
    assert_eq!(
        answered_by(obs.observe(&request("Bash")).await.unwrap()),
        LinkId::DeepSeek
    );
    assert_eq!(a.calls(), 3);
    assert!(obs.held_until(LinkId::Claude).is_some());

    let (a, b, c) = three(vec![err(FailureKind::Transport), ok(OBS)], vec![], vec![]);
    let (obs, _) = observer(&[&a, &b, &c]);
    assert_eq!(
        answered_by(obs.observe(&request("Bash")).await.unwrap()),
        LinkId::Claude
    );
    assert_eq!(a.calls(), 2);
    assert_eq!(obs.held_until(LinkId::Claude), None);
}

#[tokio::test(start_paused = true)]
async fn hung_link_times_out_as_transport() {
    let (a, b, c) = three(vec![None, None, None], vec![ok(OBS)], vec![]);
    let (obs, _) = observer(&[&a, &b, &c]);
    assert_eq!(
        answered_by(obs.observe(&request("Bash")).await.unwrap()),
        LinkId::DeepSeek
    );
    assert_eq!(a.calls(), 3);
}

#[tokio::test(start_paused = true)]
async fn malformed_reply_is_asked_once_then_dropped() {
    let (a, b, c) = three(vec![ok("Skipping."), ok(OBS)], vec![], vec![]);
    let (obs, _) = observer(&[&a, &b, &c]);
    assert_eq!(
        answered_by(obs.observe(&request("Bash")).await.unwrap()),
        LinkId::Claude
    );
    assert_eq!(a.calls(), 2);
    assert!(
        a.last_user()
            .ends_with("<files_read> and <files_modified> inside each <observation>.")
    );

    let (a, b, c) = three(vec![ok("Skipping."), ok("")], vec![ok(OBS)], vec![]);
    let (obs, _) = observer(&[&a, &b, &c]);
    match obs.observe(&request("Bash")).await.unwrap() {
        Outcome::Dropped { link, .. } => assert_eq!(link, LinkId::Claude),
        other => panic!("expected dropped, got {other:?}"),
    }
    assert_eq!((a.calls(), b.calls()), (2, 0));
    assert_eq!(obs.held_until(LinkId::Claude), None);
}

#[tokio::test(start_paused = true)]
async fn observe_accepts_skip_and_rejects_summary() {
    let (a, b, c) = three(
        vec![ok(r#"<skip_summary reason="noise" />"#)],
        vec![],
        vec![],
    );
    let (obs, _) = observer(&[&a, &b, &c]);
    let Outcome::Parsed { parsed, .. } = obs.observe(&request("Bash")).await.unwrap() else {
        panic!("expected parsed")
    };
    assert!(parsed.summary.unwrap().skipped);

    let (a, b, c) = three(vec![ok(SUMMARY), ok(SUMMARY)], vec![], vec![]);
    let (obs, _) = observer(&[&a, &b, &c]);
    assert!(matches!(
        obs.observe(&request("Bash")).await.unwrap(),
        Outcome::Dropped { .. }
    ));
}

#[tokio::test(start_paused = true)]
async fn summarize_accepts_summary_only() {
    let (a, b, c) = three(vec![ok(SUMMARY)], vec![], vec![]);
    let (obs, _) = observer(&[&a, &b, &c]);
    let Outcome::Parsed { parsed, link } = obs.summarize(&summary_request()).await.unwrap() else {
        panic!("expected parsed")
    };
    assert_eq!(link, LinkId::Claude);
    assert_eq!(parsed.summary.unwrap().learned.as_deref(), Some("l"));
    assert!(
        a.last_user()
            .contains("--- MODE SWITCH: PROGRESS SUMMARY ---")
    );
    assert!(a.last_user().contains("Fixed the parser."));
    // continuation framing for prompt_number > 1
    assert!(
        a.last_system()
            .contains("Hello memory agent, you are continuing to observe")
    );

    let (a, b, c) = three(vec![ok(OBS), ok(OBS)], vec![], vec![]);
    let (obs, _) = observer(&[&a, &b, &c]);
    assert!(matches!(
        obs.summarize(&summary_request()).await.unwrap(),
        Outcome::Dropped { .. }
    ));
}

#[tokio::test(start_paused = true)]
async fn all_links_failed() {
    let (a, b, c) = three(
        vec![err(FailureKind::Auth)],
        vec![err(FailureKind::Quota)],
        vec![err(FailureKind::Other)],
    );
    let (obs, _) = observer(&[&a, &b, &c]);
    assert!(matches!(
        obs.observe(&request("Bash")).await,
        Err(ObserverError::AllLinksFailed { .. })
    ));
    // every link held now: no call at all
    assert!(matches!(
        obs.observe(&request("Bash")).await,
        Err(ObserverError::AllLinksFailed { .. })
    ));
    assert_eq!((a.calls(), b.calls(), c.calls()), (1, 1, 1));
}

#[tokio::test(start_paused = true)]
async fn skip_listed_tool_makes_no_call() {
    let (a, b, c) = three(vec![ok(OBS)], vec![], vec![]);
    let (obs, _) = observer(&[&a, &b, &c]);
    assert!(matches!(
        obs.observe(&request("todowrite")).await.unwrap(),
        Outcome::SkippedTool
    ));
    assert_eq!(a.calls(), 0);
}

// --- settings ---

fn settings(pairs: &[(&str, &str)]) -> common::config::Settings {
    let dir = tempfile::tempdir().unwrap();
    let map: HashMap<String, String> = pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    common::config::load(&dir.path().join("config.toml"), move |k| {
        map.get(k).cloned()
    })
    .unwrap()
}

#[test]
fn config_defaults() {
    let c = ObserverConfig::from_settings(&settings(&[]));
    assert_eq!(
        c.skip_tools,
        [
            "ListMcpResourcesTool",
            "SlashCommand",
            "Skill",
            "TodoWrite",
            "AskUserQuestion"
        ]
    );
    assert_eq!(c.llm_timeout, Duration::from_millis(180_000));
    assert_eq!(c.retries, 2);
    assert_eq!(c.max_output_tokens, 4096);
}

#[test]
fn config_max_output_tokens_rule() {
    let tokens = |v: &str| {
        ObserverConfig::from_settings(&settings(&[("MEMORY_OBSERVER_MAX_OUTPUT_TOKENS", v)]))
            .max_output_tokens
    };
    assert_eq!(tokens("8192"), 8192);
    assert_eq!(tokens("256"), 256);
    assert_eq!(tokens("1000000"), 1_000_000);
    assert_eq!(tokens("255"), 4096);
    assert_eq!(tokens("1000001"), 4096);
    assert_eq!(tokens("-5"), 4096);
    assert_eq!(tokens("12.5"), 4096);
    assert_eq!(tokens("abc"), 4096);
    let c = ObserverConfig::from_settings(&settings(&[
        ("MEMORY_SKIP_TOOLS", " Bash , ,Read"),
        ("MEMORY_LLM_TIMEOUT_MS", "60000"),
    ]));
    assert_eq!(c.skip_tools, ["Bash", "Read"]);
    assert_eq!(c.llm_timeout, Duration::from_millis(60_000));
}

#[test]
fn http_chain_specs() {
    // the retired flat DeepSeek key is never a tier: every key comes from a provider section
    assert!(chain_specs(&settings(&[("DEEPSEEK_API_KEY", "dk")])).is_empty());
    assert!(chain_specs(&settings(&[])).is_empty());
}

#[test]
fn http_chain_specs_read_provider_sections() {
    // a key saved by `!key` lives in `[provider_<name>]`, not in the old flat keys
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("config.toml");
    std::fs::write(
        &file,
        "[provider_ds]\nbase_url = \"https://api.deepseek.com/\"\napi_key = \"pk\"\n\
         [provider_zai]\nbase_url = \"https://api.z.ai/api/paas/v4/\"\napi_key = \"pz\"\n\
         [provider_box]\nbase_url = \"http://127.0.0.1:8080/v1\"\napi_key = \"\"\n",
    )
    .unwrap();
    let old = HashMap::from([("DEEPSEEK_API_KEY".to_string(), "dk".to_string())]);
    let settings = common::config::load(&file, move |k| old.get(k).cloned()).unwrap();
    let specs = chain_specs(&settings);
    let got: Vec<_> = specs
        .iter()
        .map(|s| (s.link, s.base_url.as_str(), s.api_key.as_str()))
        .collect();
    assert_eq!(
        got,
        [
            (LinkId::DeepSeek, "https://api.deepseek.com", "pk"),
            (LinkId::Zai, "https://api.z.ai/api/paas/v4", "pz"),
        ]
    );
    // `[provider_zai]` (boot moves the retired `[harness] openai_*` keys there) is the z.ai tier on
    // any host, like the old keys were
    std::fs::write(
        &file,
        "[provider_zai]\nbase_url = \"https://openrouter.ai/api/v1\"\napi_key = \"po\"\n",
    )
    .unwrap();
    // no DeepSeek provider left: the flat `dk` is not used
    let specs = chain_specs(&settings);
    assert_eq!(specs.len(), 1);
    assert_eq!(
        (
            specs[0].link,
            specs[0].base_url.as_str(),
            specs[0].api_key.as_str()
        ),
        (LinkId::Zai, "https://openrouter.ai/api/v1", "po")
    );
}

#[test]
fn link_names() {
    assert_eq!(LinkId::Claude.name(), "claude-haiku");
    assert_eq!(LinkId::DeepSeek.name(), "deepseek-flash");
    assert_eq!(LinkId::Zai.name(), "glm-5.3-flash");
}
// --- Display / Debug ---

#[test]
fn link_failure_displays_kind_and_message() {
    let failure = fail(FailureKind::Quota, "out of credits");
    assert_eq!(failure.to_string(), "Quota: out of credits");
    let boxed: Box<dyn std::error::Error> = Box::new(failure);
    assert_eq!(boxed.to_string(), "Quota: out of credits");
}

#[test]
fn chain_spec_debug_hides_the_api_key() {
    let spec = memory::observer::ChainSpec {
        link: LinkId::Zai,
        model: "glm-5.3-flash".to_string(),
        base_url: "https://api.z.ai/v4".to_string(),
        api_key: "sk-very-secret".to_string(),
    };
    let shown = format!("{spec:?}");
    assert!(shown.contains("ChainSpec"));
    assert!(shown.contains("Zai"));
    assert!(shown.contains("glm-5.3-flash"));
    assert!(shown.contains("https://api.z.ai/v4"));
    assert!(!shown.contains("sk-very-secret"), "{shown}");
    assert!(!shown.contains("api_key"), "{shown}");
}

#[test]
fn error_display_counts_failures() {
    let error = ObserverError::AllLinksFailed {
        failures: vec![
            (LinkId::Claude, fail(FailureKind::Auth, "a")),
            (LinkId::Zai, fail(FailureKind::Other, "b")),
        ],
    };
    assert_eq!(
        error.to_string(),
        "observer: every link failed or is held (2 failed)"
    );
}

// --- logs: a capturing subscriber (log fields are only evaluated when a subscriber is on) ---

type Logged = Arc<Mutex<Vec<(tracing::Level, String, Vec<(String, String)>)>>>;

/// One global subscriber for the whole test binary (a per-test scoped one races the callsite
/// interest cache across test threads); it files each event under the logging thread's sink.
struct Capture;

thread_local! {
    static SINK: std::cell::RefCell<Option<Logged>> = const { std::cell::RefCell::new(None) };
}

/// Clears the thread's sink when the test ends.
struct SinkGuard;

impl Drop for SinkGuard {
    fn drop(&mut self) {
        SINK.with(|s| *s.borrow_mut() = None);
    }
}

struct Fields(Vec<(String, String)>);

impl tracing::field::Visit for Fields {
    fn record_str(&mut self, field: &tracing::field::Field, value: &str) {
        self.0.push((field.name().to_string(), value.to_string()));
    }
    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
        self.0
            .push((field.name().to_string(), format!("{value:?}")));
    }
}

impl tracing::Subscriber for Capture {
    fn enabled(&self, _: &tracing::Metadata<'_>) -> bool {
        true
    }
    fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        tracing::span::Id::from_u64(1)
    }
    fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}
    fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}
    fn event(&self, event: &tracing::Event<'_>) {
        let mut fields = Fields(Vec::new());
        event.record(&mut fields);
        let message = fields
            .0
            .iter()
            .find(|(k, _)| k == "message")
            .map(|(_, v)| v.clone())
            .unwrap_or_default();
        SINK.with(|sink| {
            if let Some(logged) = sink.borrow().as_ref() {
                logged
                    .lock()
                    .unwrap()
                    .push((*event.metadata().level(), message, fields.0));
            }
        });
    }
    fn enter(&self, _: &tracing::span::Id) {}
    fn exit(&self, _: &tracing::span::Id) {}
}

fn capture() -> (Logged, SinkGuard) {
    static INSTALL: std::sync::Once = std::sync::Once::new();
    INSTALL.call_once(|| {
        tracing::subscriber::set_global_default(Capture).expect("no other global subscriber");
    });
    let logged: Logged = Arc::new(Mutex::new(Vec::new()));
    SINK.with(|s| *s.borrow_mut() = Some(Arc::clone(&logged)));
    (logged, SinkGuard)
}

/// Every event whose message is `message`: its fields by name.
fn events(logged: &Logged, message: &str) -> Vec<HashMap<String, String>> {
    logged
        .lock()
        .unwrap()
        .iter()
        .filter(|(_, m, _)| m == message)
        .map(|(_, _, f)| f.iter().cloned().collect())
        .collect()
}

/// The fields of the one event whose message is `message`.
fn event(logged: &Logged, message: &str) -> HashMap<String, String> {
    let mut hits = events(logged, message);
    assert_eq!(
        hits.len(),
        1,
        "log {message:?}: {:?}",
        logged.lock().unwrap()
    );
    hits.remove(0)
}

#[tokio::test(start_paused = true)]
async fn logs_the_parsed_reply() {
    let (logged, _guard) = capture();
    let (a, b, c) = three(vec![ok(OBS)], vec![], vec![]);
    let (obs, _) = observer(&[&a, &b, &c]);
    obs.observe(&request("Bash")).await.unwrap();
    let f = event(&logged, "observer: reply parsed");
    assert_eq!(f["step"], "observe");
    assert_eq!(f["link"], "claude-haiku");
    assert_eq!(f["count"], "1");
    assert_eq!(f["skipped"], "false");
    assert_eq!(f["outcome"], "ok");
    assert_eq!(f["ms"], "0");

    let (a, b, c) = three(vec![ok(SUMMARY)], vec![], vec![]);
    let (obs, _) = observer(&[&a, &b, &c]);
    obs.summarize(&summary_request()).await.unwrap();
    let steps: Vec<String> = events(&logged, "observer: reply parsed")
        .into_iter()
        .map(|f| f["step"].clone())
        .collect();
    assert_eq!(steps, ["observe", "summarize"]);
}

#[tokio::test(start_paused = true)]
async fn logs_a_held_link_skipped_with_its_remaining_time() {
    let (logged, _guard) = capture();
    let (a, b, c) = three(
        vec![err(FailureKind::Other)],
        vec![ok(OBS), ok(OBS)],
        vec![],
    );
    let (obs, clock) = observer(&[&a, &b, &c]);
    obs.observe(&request("Bash")).await.unwrap();
    let f = event(&logged, "observer: link failed, falling back");
    assert_eq!(f["link"], "claude-haiku");
    assert_eq!(f["reason"], "Other");
    assert_eq!(f["hold_s"], "300");
    assert_eq!(f["error"], "boom");

    clock.advance(Duration::from_secs(100));
    obs.observe(&request("Bash")).await.unwrap();
    let f = event(&logged, "observer: link skipped");
    assert_eq!(f["link"], "claude-haiku");
    assert_eq!(f["reason"], "held");
    assert_eq!(f["held_s"], "200");
}

#[tokio::test(start_paused = true)]
async fn logs_no_hold_seconds_for_context_overflow() {
    let (logged, _guard) = capture();
    let (a, b, c) = three(
        vec![err(FailureKind::ContextOverflow)],
        vec![ok(OBS)],
        vec![],
    );
    let (obs, _) = observer(&[&a, &b, &c]);
    obs.observe(&request("Bash")).await.unwrap();
    let f = event(&logged, "observer: link failed, falling back");
    assert_eq!(f["reason"], "ContextOverflow");
    assert_eq!(f["hold_s"], "0");
}

#[tokio::test(start_paused = true)]
async fn logs_the_malformed_reply_then_the_drop() {
    let (logged, _guard) = capture();
    let long = "x".repeat(300);
    let (a, b, c) = three(vec![ok(&long), ok("")], vec![], vec![]);
    let (obs, _) = observer(&[&a, &b, &c]);
    assert!(matches!(
        obs.observe(&request("Bash")).await.unwrap(),
        Outcome::Dropped { .. }
    ));
    let f = event(&logged, "observer: malformed reply, asking again");
    assert_eq!(f["link"], "claude-haiku");
    assert_eq!(f["reason"], "prose reply");
    assert_eq!(f["len"], "300");
    // the log preview is cut at 120 characters
    assert_eq!(f["preview"], "x".repeat(120));
    let f = event(&logged, "observer: reply dropped");
    assert_eq!(f["step"], "observe");
    assert_eq!(f["link"], "claude-haiku");
    assert_eq!(f["reason"], "empty reply");
    assert_eq!(f["len"], "0");
}

#[tokio::test(start_paused = true)]
async fn unparseable_xml_is_asked_again_then_dropped() {
    let (logged, _guard) = capture();
    let bad = "<observation>never closed";
    let (a, b, c) = three(vec![ok(bad), ok(bad)], vec![ok(OBS)], vec![]);
    let (obs, _) = observer(&[&a, &b, &c]);
    match obs.summarize(&summary_request()).await.unwrap() {
        Outcome::Dropped { link, reason } => {
            assert_eq!(link, LinkId::Claude);
            assert_eq!(reason, "unparseable xml");
        }
        other => panic!("expected dropped, got {other:?}"),
    }
    assert_eq!((a.calls(), b.calls()), (2, 0));
    let f = event(&logged, "observer: reply dropped");
    assert_eq!(f["step"], "summarize");
    assert_eq!(f["reason"], "unparseable xml");
}

#[tokio::test(start_paused = true)]
async fn failure_on_the_asked_again_call_falls_back() {
    let (a, b, c) = three(
        vec![ok("Skipping."), err(FailureKind::Auth)],
        vec![ok(OBS)],
        vec![],
    );
    let (obs, clock) = observer(&[&a, &b, &c]);
    let t0 = clock.now();
    assert_eq!(
        answered_by(obs.observe(&request("Bash")).await.unwrap()),
        LinkId::DeepSeek
    );
    assert_eq!(a.calls(), 2);
    assert_eq!(
        obs.held_until(LinkId::Claude),
        Some(t0 + Duration::from_secs(15 * 60))
    );
}

#[tokio::test(start_paused = true)]
async fn logs_each_transport_retry_and_the_final_failure() {
    let (logged, _guard) = capture();
    let transport = || err(FailureKind::Transport);
    let (a, b, c) = three(vec![transport(), transport(), transport()], vec![], vec![]);
    let (obs, _) = observer(&[&a, &b, &c]);
    let Err(ObserverError::AllLinksFailed { failures }) = obs.observe(&request("Bash")).await
    else {
        panic!("expected all links failed")
    };
    // the two links after it have no script left: they fail too, in order
    let ids: Vec<LinkId> = failures.iter().map(|(id, _)| *id).collect();
    assert_eq!(ids, [LinkId::Claude, LinkId::DeepSeek, LinkId::Zai]);
    assert_eq!(failures[0].1.kind, FailureKind::Transport);
    let attempts: Vec<String> = events(&logged, "observer: link retry")
        .into_iter()
        .map(|f| f["attempt"].clone())
        .collect();
    assert_eq!(attempts, ["1", "2"]);
    let f = event(&logged, "observer: all links failed");
    assert_eq!(f["step"], "observe");
    assert_eq!(f["count"], "3");
    assert_eq!(f["outcome"], "error");
}

#[test]
fn unreadable_provider_sections_leave_no_http_tier() {
    let (logged, _guard) = capture();
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("config.toml");
    // a provider section without its base_url is a config error, not a missing file
    std::fs::write(&file, "[provider_ds]\napi_key = \"pk\"\n").unwrap();
    let settings = common::config::load(&file, |_| None).unwrap();
    assert!(chain_specs(&settings).is_empty());
    let f = event(
        &logged,
        "observer: provider sections unreadable, no HTTP tier",
    );
    assert!(f["error"].contains("provider_ds"), "{f:?}");
}
