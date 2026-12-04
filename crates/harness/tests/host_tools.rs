//! `tools::set_host_tools`: the bin's in-process tools (memory, subagent, ...) join the built-ins.

use common::llm::ToolDef;
use futures_util::future::BoxFuture;
use harness::tools::{self, Tool, ToolCtx, ToolError, set_host_tools};
use serde_json::{Value, json};

struct Echo;

impl Tool for Echo {
    fn def(&self) -> ToolDef {
        ToolDef {
            name: "host_echo".into(),
            description: Some("echo".into()),
            parameters: json!({"type": "object"}),
        }
    }
    fn call<'a>(
        &'a self,
        input: Value,
        _ctx: &'a ToolCtx,
    ) -> BoxFuture<'a, Result<String, ToolError>> {
        Box::pin(async move { Ok(input.to_string()) })
    }
}

#[test]
fn host_tools_join_the_builtins_once_and_last() {
    let dir = tempfile::tempdir().unwrap();
    let before = tools::all(dir.path(), None).len();
    assert!(set_host_tools(Box::new(|| vec![
        Box::new(Echo) as Box<dyn Tool>
    ])));
    assert!(
        !set_host_tools(Box::new(Vec::new)),
        "a second install is refused"
    );
    let names: Vec<String> = tools::all(dir.path(), None)
        .iter()
        .map(|t| t.def().name)
        .collect();
    assert_eq!(names.len(), before + 1);
    assert_eq!(names.last().map(String::as_str), Some("host_echo"));
    assert!(names.iter().any(|n| n == "read_files"));
}
