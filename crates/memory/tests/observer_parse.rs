// From claude-mem (Apache-2.0), translated to Rust and modified; see docs/third-party-notices.md.
//! Observer XML parser tests (summary, observation,
//! schema drift, character references, fences, concepts, tag casing).

use memory::observer::{ParseResult, Parsed, ParsedObservation, ParsedSummary, parse_agent_xml};

const TYPES: [&str; 3] = ["bugfix", "discovery", "refactor"];

fn parse(raw: &str) -> ParseResult {
    parse_agent_xml(raw, &TYPES)
}

fn valid(raw: &str) -> Parsed {
    match parse(raw) {
        ParseResult::Valid(p) => p,
        ParseResult::Invalid => panic!("expected valid, got invalid for {raw:?}"),
    }
}

fn invalid(raw: &str) {
    assert_eq!(
        parse(raw),
        ParseResult::Invalid,
        "expected invalid for {raw:?}"
    );
}

fn observations(raw: &str) -> Vec<ParsedObservation> {
    let p = valid(raw);
    assert!(p.summary.is_none(), "expected observations, got a summary");
    p.observations
}

fn summary(raw: &str) -> ParsedSummary {
    valid(raw).summary.expect("expected a summary")
}

// --- summary path ---

#[test]
fn summary_rejects_plain_text_and_empty() {
    invalid("This is just plain text.");
    invalid("");
    invalid("   \n  ");
}

#[test]
fn summary_inside_observation_is_not_a_summary() {
    invalid("<observation>done <summary>some content here</summary></observation>");
}

#[test]
fn summary_without_sub_tags_is_invalid() {
    invalid("<summary>This session was productive.</summary>");
}

#[test]
fn summary_with_one_field_is_valid() {
    let s = summary("<summary><request>Fix the bug</request></summary>");
    assert_eq!(s.request.as_deref(), Some("Fix the bug"));
    assert_eq!(s.investigated, None);
    assert_eq!(s.learned, None);
    assert!(!s.skipped);
}

#[test]
fn summary_full() {
    let s = summary(
        "<summary><request>r</request><investigated>i</investigated><learned>l</learned>\
         <completed>c</completed><next_steps>n</next_steps></summary>",
    );
    assert_eq!(s.request.as_deref(), Some("r"));
    assert_eq!(s.investigated.as_deref(), Some("i"));
    assert_eq!(s.learned.as_deref(), Some("l"));
    assert_eq!(s.completed.as_deref(), Some("c"));
    assert_eq!(s.next_steps.as_deref(), Some("n"));
    assert_eq!(s.notes, None);
}

#[test]
fn skip_summary_with_reason() {
    let p = valid(r#"<skip_summary reason="no work done"/>"#);
    assert!(p.observations.is_empty());
    let s = p.summary.unwrap();
    assert!(s.skipped);
    assert_eq!(s.skip_reason.as_deref(), Some("no work done"));
    assert_eq!(s.request, None);
}

#[test]
fn skip_summary_padded_and_fenced() {
    let s = summary("\n  <skip_summary reason=\"agent bookkeeping\"/>  \n");
    assert!(s.skipped);
    assert_eq!(s.skip_reason.as_deref(), Some("agent bookkeeping"));
    let s = summary("```xml\n<skip_summary />\n```");
    assert!(s.skipped);
    assert_eq!(s.skip_reason, None);
}

#[test]
fn observation_root_yields_no_summary() {
    let p = valid("<observation><title>foo</title></observation>");
    assert!(p.summary.is_none());
    assert_eq!(p.observations.len(), 1);
}

#[test]
fn first_root_decides_kind() {
    let obs = observations(
        "<observation><title>obs title</title></observation><summary><request>r</request></summary>",
    );
    assert_eq!(obs[0].title.as_deref(), Some("obs title"));
}

// --- observations ---

#[test]
fn observation_with_title() {
    let obs = observations(
        "<observation>\n  <type>discovery</type>\n  <title>Found a bug in auth module</title>\n  \
         <narrative>The token refresh logic skips expired tokens.</narrative>\n</observation>",
    );
    assert_eq!(obs.len(), 1);
    assert_eq!(obs[0].kind, "discovery");
    assert_eq!(obs[0].title.as_deref(), Some("Found a bug in auth module"));
    assert_eq!(
        obs[0].narrative.as_deref(),
        Some("The token refresh logic skips expired tokens.")
    );
}

#[test]
fn label_wrapped_title_unwraps() {
    let obs = observations(
        "<observation><type>discovery</type><title>[**title**: Example observation]</title>\
         <narrative>Some narrative.</narrative></observation>",
    );
    assert_eq!(obs[0].title.as_deref(), Some("Example observation"));
    for title in [
        "[Example observation]",
        "**title**: Example",
        "[**title**: ]",
        "[**subtitle**: x]",
    ] {
        let xml = format!(
            "<observation><type>discovery</type><title>{title}</title><narrative>n</narrative></observation>"
        );
        assert_eq!(observations(&xml)[0].title.as_deref(), Some(title));
    }
}

#[test]
fn single_content_fields_survive() {
    let obs = observations(
        "<observation><type>bugfix</type><narrative>Patched it.</narrative></observation>",
    );
    assert_eq!(obs[0].title, None);
    assert_eq!(obs[0].narrative.as_deref(), Some("Patched it."));
    let obs = observations(
        "<observation><type>discovery</type><facts><fact>File limit is hardcoded to 5</fact></facts></observation>",
    );
    assert_eq!(obs[0].facts, vec!["File limit is hardcoded to 5"]);
    let obs = observations(
        "<observation><type>refactor</type><concepts><concept>dependency-injection</concept></concepts></observation>",
    );
    assert_eq!(obs[0].concepts, vec!["dependency-injection"]);
}

#[test]
fn ghost_observations_are_dropped() {
    invalid("<observation>\n  <type>bugfix</type>\n</observation>");
    invalid(
        "<observation><type>discovery</type><title></title><narrative>   </narrative>\
         <facts></facts><concepts></concepts></observation>",
    );
    invalid("<observation><type>bugfix</type><title/><narrative/></observation>");
    invalid(
        "<observation><type>discovery</type><subtitle>Only a subtitle</subtitle></observation>",
    );
    let obs = observations(
        "<observation><type>bugfix</type></observation>\
         <observation><type>discovery</type><title>Real observation</title></observation>\
         <observation><type>refactor</type><title></title><narrative>  </narrative></observation>",
    );
    assert_eq!(obs.len(), 1);
    assert_eq!(obs[0].title.as_deref(), Some("Real observation"));
}

#[test]
fn prose_salvage() {
    let xml = "<observation>\n      <type>discovery</type>\n      Refactored transformer_markdown.py helpers and narrowed the shared formatting path.\n      The follow-up kept the line-range handling aligned with the new helpers.\n    </observation>";
    let obs = observations(xml);
    assert_eq!(obs[0].kind, "discovery");
    assert_eq!(
        obs[0].title.as_deref(),
        Some("Refactored transformer_markdown.py helpers and narrowed the shared formatting path.")
    );
    let n = obs[0].narrative.as_deref().unwrap();
    assert!(n.contains("line-range handling aligned with the new helpers"));
    assert!(!n.contains("Refactored transformer_markdown.py"));
}

#[test]
fn prose_salvage_long_first_line() {
    let xml = format!(
        "<observation>\n<type>discovery</type>\n{}\nFollow-up detail stays in the narrative.\n</observation>",
        "A".repeat(140)
    );
    let obs = observations(&xml);
    assert_eq!(obs[0].title, Some(format!("{}...", "A".repeat(117))));
    let n = obs[0].narrative.as_deref().unwrap();
    assert!(n.contains(&"A".repeat(23)));
    assert!(n.contains("Follow-up detail stays in the narrative."));
}

#[test]
fn prose_salvage_keeps_graphemes_whole() {
    for cluster in ["🧠", "e\u{0301}", "👩\u{200d}💻"] {
        let xml = format!(
            "<observation>\n<type>discovery</type>\n{}{cluster}{}\nFollow-up detail stays in the narrative.\n</observation>",
            "A".repeat(116),
            "B".repeat(10)
        );
        let obs = observations(&xml);
        assert_eq!(
            obs[0].title,
            Some(format!("{}{cluster}...", "A".repeat(116))),
            "{cluster}"
        );
        assert_eq!(
            obs[0].narrative,
            Some(format!(
                "{}\nFollow-up detail stays in the narrative.",
                "B".repeat(10)
            ))
        );
    }
}

#[test]
fn type_fallback_and_preserve() {
    let obs = observations("<observation><title>Missing type field</title></observation>");
    assert_eq!(obs[0].kind, "bugfix");
    let obs = observations("<observation><type>code</type><title>t</title></observation>");
    assert_eq!(obs[0].kind, "code");
    let obs = observations("<observation><type>sample-gate</type><title>t</title></observation>");
    assert_eq!(obs[0].kind, "sample-gate");
    let reordered = ["refactor", "bugfix", "discovery"];
    match parse_agent_xml(
        "<observation><title>No type, reordered enum</title></observation>",
        &reordered,
    ) {
        ParseResult::Valid(p) => assert_eq!(p.observations[0].kind, "refactor"),
        ParseResult::Invalid => panic!("invalid"),
    }
}

#[test]
fn no_blocks_is_invalid() {
    invalid("Some text without any observations.");
}

#[test]
fn file_arrays() {
    let obs = observations(
        "<observation><type>bugfix</type><title>File read tracking</title>\
         <files_read><file>src/utils.ts</file><file>src/parser.ts</file></files_read>\
         <files_modified><file>src/utils.ts</file></files_modified></observation>",
    );
    assert_eq!(obs[0].files_read, vec!["src/utils.ts", "src/parser.ts"]);
    assert_eq!(obs[0].files_modified, vec!["src/utils.ts"]);
}

// --- fences ---

#[test]
fn fences() {
    let obs = observations(
        "```xml\n<observation>\n  <type>discovery</type>\n  <title>Fenced with lang</title>\n  <narrative>Wrapped in xml-tagged code fence.</narrative>\n</observation>\n```",
    );
    assert_eq!(obs[0].title.as_deref(), Some("Fenced with lang"));
    assert_eq!(
        obs[0].narrative.as_deref(),
        Some("Wrapped in xml-tagged code fence.")
    );
    let obs = observations(
        "```\n<observation>\n  <type>bugfix</type>\n  <title>Bare fence</title>\n</observation>\n```",
    );
    assert_eq!(obs[0].title.as_deref(), Some("Bare fence"));
    let obs = observations(
        "Some intro prose.\n<observation>\n  <type>refactor</type>\n  <title>Mid-text observation</title>\n</observation>\nTrailing prose.",
    );
    assert_eq!(obs[0].title.as_deref(), Some("Mid-text observation"));
    let obs = observations(
        "Lead-in text with ```inline``` markers.\n<observation>\n  <type>discovery</type>\n  <title>Body with ``` inside narrative</title>\n  <narrative>Snippet: ```\nfoo\n``` end of snippet.</narrative>\n</observation>\nTrailing ``` prose with another ``` mark.",
    );
    assert_eq!(
        obs[0].title.as_deref(),
        Some("Body with ``` inside narrative")
    );
    assert!(obs[0].narrative.as_deref().unwrap().contains("```"));
}

// --- concepts ---

#[test]
fn concepts_normalized() {
    let obs = observations(
        "<observation><type>discovery</type><title>t</title><concepts><concept>gotcha: some long description</concept></concepts></observation>",
    );
    assert_eq!(obs[0].concepts, vec!["gotcha"]);
    let obs = observations(
        "<observation><type>discovery</type><title>t</title><concepts>\
         <concept>discovery</concept><concept>discovery: echoed</concept><concept>pattern</concept></concepts></observation>",
    );
    assert_eq!(obs[0].concepts, vec!["pattern"]);
    let obs = observations(
        "<observation><type>discovery</type><title>t</title><concepts><concept>: only a description</concept></concepts></observation>",
    );
    assert!(obs[0].concepts.is_empty());
}

// --- tag casing ---

#[test]
fn tag_casing() {
    let obs = observations(
        "<observation><type>discovery</type><title>t</title><Facts><fact>f1</fact></Facts><narrative>n</narrative><Concepts><concept>gotcha</concept></Concepts><Files_read><file>a.ts</file></Files_read><Files_modified><file>b.ts</file></Files_modified></observation>",
    );
    assert_eq!(obs[0].facts, vec!["f1"]);
    assert_eq!(obs[0].concepts, vec!["gotcha"]);
    assert_eq!(obs[0].files_read, vec!["a.ts"]);
    assert_eq!(obs[0].files_modified, vec!["b.ts"]);
    let obs = observations(
        "<Observation><type>discovery</type><title>t</title><facts><Fact>f1</Fact></facts><concepts><Concept>c1</Concept></concepts><files_read><File>a.ts</File></files_read></Observation>",
    );
    assert_eq!(obs[0].facts, vec!["f1"]);
    assert_eq!(obs[0].concepts, vec!["c1"]);
    assert_eq!(obs[0].files_read, vec!["a.ts"]);
    let obs = observations(
        "<observation><type>discovery</type><title>Reporter-shaped output</title><narrative>n</narrative><Concepts><concept>security_note</concept><concept>gotcha</concept></Concepts><Files_read><file>terraform/task_definition</file></Files_read><Files_modified><file>issues/418</file></Files_modified></observation>",
    );
    assert_eq!(obs[0].concepts, vec!["security_note", "gotcha"]);
    let s = summary("<Summary><Request>r</Request><learned>l</learned></Summary>");
    assert_eq!(s.request.as_deref(), Some("r"));
    assert_eq!(s.learned.as_deref(), Some("l"));
    let s = summary(r#"<Skip_summary reason="x"/>"#);
    assert!(s.skipped);
    assert_eq!(s.skip_reason.as_deref(), Some("x"));
    invalid("<observation><Type>bugfix</Type><title></title><narrative></narrative></observation>");
}

// --- schema drift ---

#[test]
fn schema_drift() {
    let p = valid(
        "<observation><kind>bugfix</kind><detail>Fixed the retry loop</detail></observation>",
    );
    assert_eq!(p.observations.len(), 1);
    assert_eq!(
        p.schema_drift,
        Some(vec!["detail".to_string(), "kind".to_string()])
    );
    let p = valid(
        "<observation><type>bugfix</type><title>Fixed it</title><facts><fact>f</fact></facts></observation>",
    );
    assert_eq!(p.schema_drift, None);
    let p = valid(
        "<observation><type>bugfix</type><title>Fixed it</title><severity>high</severity></observation>",
    );
    assert_eq!(p.schema_drift, None);
    let p = valid("<observation><Kind>bugfix</Kind><Detail>Fixed</Detail></observation>");
    assert_eq!(
        p.schema_drift,
        Some(vec!["detail".to_string(), "kind".to_string()])
    );
    invalid("<observation><kind></kind></observation>");
}

// --- character references ---

#[test]
fn references_decode_in_observation_fields() {
    let obs = observations(
        "<observation><type>discovery</type>\
         <title>Quotes &quot;double&quot; and &apos;single&apos;</title>\
         <subtitle>A &amp; B</subtitle><narrative>x &lt; y &gt; z</narrative>\
         <facts><fact>Literal &amp;lt;tag&amp;gt;</fact></facts>\
         <files_read><file>src/A&amp;B.ts</file></files_read>\
         <files_modified><file>src/&#x65E5;&#26412;.ts</file><file>  src/edge.ts&#32;  </file></files_modified>\
         </observation>",
    );
    let o = &obs[0];
    assert_eq!(o.title.as_deref(), Some(r#"Quotes "double" and 'single'"#));
    assert_eq!(o.subtitle.as_deref(), Some("A & B"));
    assert_eq!(o.narrative.as_deref(), Some("x < y > z"));
    assert_eq!(o.facts, vec!["Literal &lt;tag&gt;"]);
    assert_eq!(o.files_read, vec!["src/A&B.ts"]);
    assert_eq!(o.files_modified, vec!["src/日本.ts", "src/edge.ts "]);
}

#[test]
fn references_decode_in_summary_and_skip() {
    let s = summary(
        "<summary><request>Ship &amp; verify &#x1F642;</request><learned>&lt;tag&gt; is text</learned></summary>",
    );
    assert_eq!(s.request.as_deref(), Some("Ship & verify 🙂"));
    assert_eq!(s.learned.as_deref(), Some("<tag> is text"));
    let s = summary(r#"<skip_summary reason="Already &quot;done&quot; &amp;lt;literal&amp;gt;"/>"#);
    assert_eq!(
        s.skip_reason.as_deref(),
        Some(r#"Already "done" &lt;literal&gt;"#)
    );
}

#[test]
fn whitespace_references_count_as_empty() {
    for field in [
        "request",
        "investigated",
        "learned",
        "completed",
        "next_steps",
    ] {
        for value in ["&#32;", "&#x20;", "&#9;&#10;&#13;", " &#32;\n&#x20; "] {
            invalid(&format!("<summary><{field}>{value}</{field}></summary>"));
        }
    }
    let obs = observations(
        "<observation><type>discovery</type><title>t</title>\
         <facts><fact>  </fact><fact>&#32;&#9;&#10;</fact><fact>Useful fact</fact></facts>\
         <files_read><file>&#32;</file><file>src/edge.ts&#32;</file></files_read></observation>",
    );
    assert_eq!(obs[0].facts, vec!["Useful fact"]);
    assert_eq!(obs[0].files_read, vec!["src/edge.ts "]);
    let s = summary(
        "<summary><request>&#32;Fix the bug&#32;</request><learned>&#9;&#10;</learned></summary>",
    );
    assert_eq!(s.request.as_deref(), Some(" Fix the bug "));
    assert_eq!(s.learned, None);
}

#[test]
fn unknown_and_invalid_references_stay_literal() {
    let obs = observations(
        "<observation><type>discovery</type><title>A & B &unknown;</title>\
         <subtitle>&#0; &#x110000; &#xD800; &#99999999999999999999;</subtitle>\
         <narrative><![CDATA[&amp;]]></narrative></observation>",
    );
    assert_eq!(obs[0].title.as_deref(), Some("A & B &unknown;"));
    assert_eq!(
        obs[0].subtitle.as_deref(),
        Some("&#0; &#x110000; &#xD800; &#99999999999999999999;")
    );
    assert_eq!(obs[0].narrative.as_deref(), Some("<![CDATA[&amp;]]>"));
}
