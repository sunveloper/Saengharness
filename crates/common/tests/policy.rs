//! Orchestrator policy (`common::policy`, ROADMAP §Guard engine, M2): the file class of a path
//! (every row of the class table), the role × class write matrix, the brief write scope, the
//! verdict and the read denies. docs/orchestrator.md#guard-engine.

use std::path::{Path, PathBuf};

use common::policy::{
    Access, Class, ClassCtx, GUARDS, Role, Scope, Verdict, check, check_read, guard, guard_tag,
    guard_tags, is_sensitive_env, may_write,
};

const ROOT: &str = if cfg!(windows) { r"C:\repo" } else { "/repo" };

fn root() -> PathBuf {
    PathBuf::from(ROOT)
}

fn session() -> PathBuf {
    root().join(".dev").join("sessions").join("42")
}

/// No gitignore, no file on disk, the thread session dir as the one state dir.
fn class(path: &str) -> Class {
    let state = [session()];
    let ctx = ClassCtx {
        state_dirs: &state,
        ignored: None,
        first_line: None,
    };
    Class::of(&root(), Path::new(path), &ctx)
}

#[test]
fn githooks_is_vcs_only_at_the_root() {
    assert_eq!(class(".githooks/pre-commit"), Class::Vcs);
    assert_eq!(class("a/.git/config"), Class::Vcs);
    assert_ne!(class("vendors/x/.githooks/pre-commit"), Class::Vcs);
}

#[test]
fn every_row_of_the_class_table_classifies() {
    let s = session().to_string_lossy().into_owned();
    let table: &[(&str, Class)] = &[
        // secret
        (".env", Class::Secret),
        ("api/.env.local", Class::Secret),
        (".ENV.production", Class::Secret),
        ("home/.ssh/id_rsa", Class::Secret),
        ("home/.ssh/id_rsa.pub", Class::Secret),
        ("gcp/credentials-prod.json", Class::Secret),
        ("certs/server.pem", Class::Secret),
        ("certs/server.key", Class::Secret),
        ("certs/a.pfx", Class::Secret),
        ("certs/a.p12", Class::Secret),
        ("android/release.keystore", Class::Secret),
        // vcs
        (".git/config", Class::Vcs),
        (".git/hooks/pre-commit", Class::Vcs),
        (".git", Class::Vcs),
        ("vendor/x/.git/HEAD", Class::Vcs),
        (".githooks/pre-commit", Class::Vcs),
        // ci
        (".github/workflows/ci.yml", Class::Ci),
        (".gitlab-ci.yml", Class::Ci),
        ("azure-pipelines.yml", Class::Ci),
        (".circleci/config.yml", Class::Ci),
        // test
        ("tests/foo.rs", Class::Test),
        ("test/a.py", Class::Test),
        ("web/__tests__/a.tsx", Class::Test),
        ("crates/x/tests/all.rs", Class::Test),
        ("src/fixtures/a.json", Class::Test),
        ("testdata/x.bin", Class::Test),
        ("pkg/a_test.go", Class::Test),
        ("pkg/test_a.py", Class::Test),
        ("pkg/a_test.py", Class::Test),
        ("web/a.test.ts", Class::Test),
        ("web/a.spec.js", Class::Test),
        ("web/__snapshots__/a.snap", Class::Test),
        // script
        ("scripts/x.py", Class::Script),
        ("bin/run", Class::Script),
        ("tools/a.sh", Class::Script),
        ("tools/a.bash", Class::Script),
        ("tools/a.zsh", Class::Script),
        ("tools/a.fish", Class::Script),
        ("tools/a.ps1", Class::Script),
        ("tools/a.psm1", Class::Script),
        ("install.bat", Class::Script),
        ("install.cmd", Class::Script),
        // build
        ("crates/x/build.rs", Class::Build),
        ("Makefile", Class::Build),
        ("CMakeLists.txt", Class::Build),
        ("Dockerfile", Class::Build),
        ("Dockerfile.dev", Class::Build),
        ("Justfile", Class::Build),
        ("app/build.gradle", Class::Build),
        ("app/build.gradle.kts", Class::Build),
        ("App.csproj", Class::Build),
        ("App.sln", Class::Build),
        ("Cargo.toml", Class::Build),
        ("crates/x/Cargo.toml", Class::Build),
        ("Cargo.lock", Class::Build),
        ("package.json", Class::Build),
        ("package-lock.json", Class::Build),
        ("pnpm-lock.yaml", Class::Build),
        ("yarn.lock", Class::Build),
        ("pyproject.toml", Class::Build),
        ("poetry.lock", Class::Build),
        ("requirements-dev.txt", Class::Build),
        ("requirements.txt", Class::Build),
        ("go.mod", Class::Build),
        ("go.sum", Class::Build),
        ("rust-toolchain.toml", Class::Build),
        // schema
        ("migrations/001.sql", Class::Schema),
        ("migrations/001.rs", Class::Schema),
        ("api/user.schema.json", Class::Schema),
        ("openapi.yaml", Class::Schema),
        ("swagger.json", Class::Schema),
        ("proto/a.proto", Class::Schema),
        ("api/a.graphql", Class::Schema),
        ("api/a.gql", Class::Schema),
        ("db/schema.prisma", Class::Schema),
        ("a.avsc", Class::Schema),
        ("a.thrift", Class::Schema),
        ("db/seed.sql", Class::Schema),
        // source
        ("src/lib.rs", Class::Source),
        ("a.py", Class::Source),
        ("a.pyi", Class::Source),
        ("a.ts", Class::Source),
        ("a.tsx", Class::Source),
        ("a.js", Class::Source),
        ("a.jsx", Class::Source),
        ("a.mjs", Class::Source),
        ("a.cjs", Class::Source),
        ("A.java", Class::Source),
        ("a.kt", Class::Source),
        ("a.kts", Class::Source),
        ("a.go", Class::Source),
        ("a.c", Class::Source),
        ("a.h", Class::Source),
        ("a.cc", Class::Source),
        ("a.cpp", Class::Source),
        ("a.hpp", Class::Source),
        ("a.cs", Class::Source),
        ("a.fs", Class::Source),
        ("a.rb", Class::Source),
        ("a.php", Class::Source),
        ("a.swift", Class::Source),
        ("a.scala", Class::Source),
        ("a.dart", Class::Source),
        ("a.lua", Class::Source),
        ("a.vue", Class::Source),
        ("a.svelte", Class::Source),
        ("a.astro", Class::Source),
        ("a.ex", Class::Source),
        ("a.exs", Class::Source),
        ("a.erl", Class::Source),
        ("a.zig", Class::Source),
        ("a.nim", Class::Source),
        ("a.m", Class::Source),
        ("a.mm", Class::Source),
        ("a.r", Class::Source),
        ("a.jl", Class::Source),
        ("a.pl", Class::Source),
        ("a.pm", Class::Source),
        ("a.hs", Class::Source),
        ("a.ml", Class::Source),
        ("a.clj", Class::Source),
        ("a.groovy", Class::Source),
        ("a.wasm", Class::Source),
        ("a.wat", Class::Source),
        ("a.ipynb", Class::Source),
        ("docs/x.rs", Class::Source),
        // frontend_asset
        ("public/index.js", Class::FrontendAsset),
        ("static/robots.txt", Class::FrontendAsset),
        ("assets/ui/app.css", Class::FrontendAsset),
        ("a.css", Class::FrontendAsset),
        ("a.scss", Class::FrontendAsset),
        ("a.sass", Class::FrontendAsset),
        ("a.less", Class::FrontendAsset),
        ("a.styl", Class::FrontendAsset),
        ("a.html", Class::FrontendAsset),
        ("a.htm", Class::FrontendAsset),
        ("a.svg", Class::FrontendAsset),
        ("a.png", Class::FrontendAsset),
        ("a.jpg", Class::FrontendAsset),
        ("a.jpeg", Class::FrontendAsset),
        ("a.gif", Class::FrontendAsset),
        ("a.webp", Class::FrontendAsset),
        ("a.ico", Class::FrontendAsset),
        ("a.woff", Class::FrontendAsset),
        ("a.woff2", Class::FrontendAsset),
        ("a.ttf", Class::FrontendAsset),
        ("a.otf", Class::FrontendAsset),
        // config
        (".editorconfig", Class::Config),
        (".gitignore", Class::Config),
        (".gitattributes", Class::Config),
        (".saengharnessignore", Class::Config),
        (".prettierrc", Class::Config),
        (".prettierrc.json", Class::Config),
        (".eslintrc.cjs", Class::Config),
        ("rustfmt.toml", Class::Config),
        ("clippy.toml", Class::Config),
        ("config.example.toml", Class::Config),
        (".env.example", Class::Config),
        ("config.toml", Class::Config),
        ("a.yaml", Class::Config),
        ("a.yml", Class::Config),
        ("a.json", Class::Config),
        ("a.jsonc", Class::Config),
        ("a.json5", Class::Config),
        ("a.ini", Class::Config),
        ("a.cfg", Class::Config),
        ("a.conf", Class::Config),
        ("a.properties", Class::Config),
        ("a.xml", Class::Config),
        ("a.plist", Class::Config),
        // docs
        ("docs/notes.md", Class::Docs),
        ("docs/data.json", Class::Docs),
        ("docs/diagram", Class::Docs),
        ("README", Class::Docs),
        ("README.md", Class::Docs),
        ("CHANGELOG.txt", Class::Docs),
        ("LICENSE", Class::Docs),
        ("NOTICE", Class::Docs),
        ("AGENTS.md", Class::Docs),
        ("CLAUDE.md", Class::Docs),
        ("TODO.md", Class::Docs),
        ("ROADMAP2.md", Class::Docs),
        ("a.md", Class::Docs),
        ("a.mdx", Class::Docs),
        ("a.rst", Class::Docs),
        ("a.adoc", Class::Docs),
        ("a.org", Class::Docs),
        // plain_text
        ("a.txt", Class::PlainText),
        ("a.csv", Class::PlainText),
        ("a.tsv", Class::PlainText),
        ("a.log", Class::PlainText),
        ("a.jsonl", Class::PlainText),
        // generated
        ("target/debug/x.rs", Class::Generated),
        ("dist/app.js", Class::Generated),
        ("build/out.o", Class::Generated),
        ("web/node_modules/x/index.js", Class::Generated),
        (".venv/lib/a.py", Class::Generated),
        ("pkg/__pycache__/a.pyc", Class::Generated),
        ("tool.exe", Class::Generated),
        ("lib.dll", Class::Generated),
        ("a.zip", Class::Generated),
        ("a.tar.gz", Class::Generated),
        // unknown
        ("data.bin2", Class::Unknown),
        ("Procfile", Class::Unknown),
    ];
    for (path, want) in table {
        assert_eq!(class(path), *want, "{path}");
    }
    // agent_state: the thread session dir's own files, by absolute path.
    for rel in [
        "main.json",
        "rule_hook.json",
        "harness_rollover.json",
        "pending_ask.json",
        "orchestrator/notebook.json",
        "orchestrator/violations.jsonl",
        "agents/coder-1/main.json",
        "agents/coder-1/events.jsonl",
        "",
    ] {
        let path = format!("{s}/{rel}");
        assert_eq!(class(&path), Class::AgentState, "{path}");
    }
    // A plain file the model keeps in the session dir (a thread with no repo) is not state.
    assert_eq!(class(&format!("{s}/notes.md")), Class::Docs);
    // Every class has its snake_case id.
    assert_eq!(Class::FrontendAsset.id(), "frontend_asset");
    assert_eq!(Class::AgentState.id(), "agent_state");
    assert_eq!(Class::ALL.len(), 15);
}

#[test]
fn a_path_rule_beats_the_extension() {
    assert_eq!(class("tests/foo.rs"), Class::Test);
    assert_eq!(class("scripts/x.py"), Class::Script);
    assert_eq!(class("docs/x.rs"), Class::Source);
    assert_eq!(class("docs/x.md"), Class::Docs);
    assert_eq!(class("migrations/x.py"), Class::Schema);
    assert_eq!(class("Cargo.toml"), Class::Build);
    // secret, state and vcs beat every path rule.
    assert_eq!(class("tests/.env"), Class::Secret);
    assert_eq!(class(".git/tests/a.rs"), Class::Vcs);
}

#[test]
fn an_extensionless_file_with_a_shebang_is_a_script() {
    let state = [session()];
    let sniff = |p: &Path| -> Option<String> {
        let name = p.file_name()?.to_string_lossy().into_owned();
        match name.as_str() {
            "deploy" => Some("#!/usr/bin/env bash".into()),
            "notes" => Some("plain words".into()),
            _ => None,
        }
    };
    let ctx = ClassCtx {
        state_dirs: &state,
        ignored: None,
        first_line: Some(&sniff),
    };
    assert_eq!(
        Class::of(&root(), Path::new("tools/deploy"), &ctx),
        Class::Script
    );
    assert_eq!(
        Class::of(&root(), Path::new("tools/notes"), &ctx),
        Class::Unknown
    );
    // Only an extensionless file is sniffed.
    assert_eq!(
        Class::of(&root(), Path::new("tools/deploy.md"), &ctx),
        Class::Docs
    );
}

#[test]
fn a_gitignored_path_is_generated_only_when_no_rule_named_it() {
    let state = [session()];
    let ignored = |rel: &str| rel.starts_with("out/");
    let ctx = ClassCtx {
        state_dirs: &state,
        ignored: Some(&ignored),
        first_line: None,
    };
    assert_eq!(
        Class::of(&root(), Path::new("out/blob.bin2"), &ctx),
        Class::Generated
    );
    // A gitignored source file stays source: the guard is never weaker for a gitignore.
    assert_eq!(
        Class::of(&root(), Path::new("out/gen.rs"), &ctx),
        Class::Source
    );
    assert_eq!(
        Class::of(&root(), Path::new("keep/blob.bin2"), &ctx),
        Class::Unknown
    );
}

#[test]
fn windows_separators_case_and_dot_dot_are_normalized() {
    assert_eq!(class(r"tests\foo.rs"), Class::Test);
    assert_eq!(class(r".\src\lib.rs"), Class::Source);
    assert_eq!(class("./docs/./a.md"), Class::Docs);
    assert_eq!(class("src/../tests/a.rs"), Class::Test);
    assert_eq!(class("docs/../src/a.md"), Class::Docs);
    // Escaping the root: name and extension rules still apply, root-anchored rules do not.
    assert_eq!(class("../other/x.rs"), Class::Source);
    assert_eq!(class("../docs/x.json"), Class::Config);
    assert_eq!(class("../x/.git/config"), Class::Vcs);
    assert_eq!(class("../.env"), Class::Secret);
    // An absolute path inside the root is the same as its relative form.
    let abs = root().join("tests").join("a.rs");
    assert_eq!(class(&abs.to_string_lossy()), Class::Test);
    // Names and extensions fold case everywhere; paths fold on Windows only.
    assert_eq!(class("SRC/LIB.RS"), Class::Source);
    assert_eq!(class("README.MD"), Class::Docs);
    assert_eq!(class("makefile"), Class::Build);
    let upper_state = format!("{}/MAIN.JSON", session().to_string_lossy().to_uppercase());
    let want = if cfg!(windows) {
        Class::AgentState
    } else {
        Class::Config
    };
    assert_eq!(class(&upper_state), want);
}

#[test]
fn env_files_are_secret_and_templates_are_not() {
    for name in [".env", ".env.local", "a/.ENV.prod", ".env. ", ".env:stream"] {
        assert!(is_sensitive_env(name), "{name}");
        assert_eq!(class(name), Class::Secret, "{name}");
    }
    for name in [".env.example", ".env.sample", "x/.env.template"] {
        assert!(!is_sensitive_env(name), "{name}");
        assert_eq!(class(name), Class::Config, "{name}");
    }
    assert!(!is_sensitive_env("x/.environment"));
}

#[test]
fn the_role_by_class_write_matrix() {
    use Access::{Allow as A, Deny as D, Ignore as I, Scoped as S};
    // Rows in Class::ALL order; columns orchestrator, scout, coder, reviewer, writer.
    let want: [(Class, [Access; 5]); 15] = [
        (Class::Secret, [D, D, D, D, D]),
        (Class::AgentState, [D, D, D, D, D]),
        (Class::Vcs, [D, D, D, D, D]),
        (Class::Ci, [D, D, S, D, D]),
        (Class::Test, [D, D, S, D, D]),
        (Class::Script, [D, D, S, D, D]),
        (Class::Build, [D, D, S, D, D]),
        (Class::Schema, [D, D, S, D, D]),
        (Class::Source, [D, D, S, D, D]),
        (Class::FrontendAsset, [D, D, S, D, D]),
        (Class::Config, [A, D, S, D, D]),
        (Class::Docs, [A, D, S, D, A]),
        (Class::PlainText, [A, D, S, D, A]),
        (Class::Generated, [I, I, I, I, I]),
        (Class::Unknown, [A, D, S, D, D]),
    ];
    assert_eq!(
        want.iter().map(|(c, _)| *c).collect::<Vec<_>>(),
        Class::ALL.to_vec()
    );
    for (class, row) in want {
        for (role, access) in Role::ALL.into_iter().zip(row) {
            assert_eq!(
                may_write(role, class),
                access,
                "{} x {}",
                role.id(),
                class.id()
            );
        }
    }
}

/// D3 (docs/designs/orchestrator-open-shell.md): the orchestrator's file tools write every
/// class but the code ones, and its shell (D2 layers 3-5) is judged by this same matrix, so a
/// matrix edit that opens or closes a class keeps both tools in step.
#[test]
fn the_orchestrator_writes_every_class_but_code() {
    use Access::{Allow as A, Deny as D};
    let code = [
        Class::Ci,
        Class::Test,
        Class::Script,
        Class::Build,
        Class::Schema,
        Class::Source,
        Class::FrontendAsset,
    ];
    for class in Class::ALL {
        let closed = code.contains(&class)
            || matches!(class, Class::Secret | Class::Vcs | Class::AgentState);
        assert_eq!(
            may_write(Role::Orchestrator, class) == D,
            closed,
            "{}",
            class.id()
        );
    }
    // Spelled out: the classes D3 opens, and the ones it keeps shut.
    for class in [Class::Config, Class::Docs, Class::PlainText, Class::Unknown] {
        assert_eq!(may_write(Role::Orchestrator, class), A, "{}", class.id());
    }
    for class in [Class::Source, Class::Test, Class::Secret] {
        assert_eq!(may_write(Role::Orchestrator, class), D, "{}", class.id());
    }
    // The file tool agrees: an unknown path is writable, a source path is not.
    let ctx = ClassCtx {
        state_dirs: &[],
        ignored: None,
        first_line: None,
    };
    assert_eq!(
        check(
            Role::Orchestrator,
            &root(),
            Path::new("data.bin2"),
            None,
            &ctx
        ),
        Verdict::Allow
    );
    assert!(matches!(
        check(
            Role::Orchestrator,
            &root(),
            Path::new("src/lib.rs"),
            None,
            &ctx
        ),
        Verdict::Deny { .. }
    ));
    // No other role gained a class: a coder is still scoped, a scout still denied.
    assert_eq!(may_write(Role::Coder, Class::Unknown), Access::Scoped);
    assert_eq!(may_write(Role::Scout, Class::Unknown), D);
}

#[test]
fn the_verdict_applies_class_then_scope() {
    let state = [session()];
    let ctx = ClassCtx {
        state_dirs: &state,
        ignored: None,
        first_line: None,
    };
    let scope = Scope::parse(r#"{"write": ["src/policy/**", "docs/*.md"]}"#).unwrap();
    let verdict = |role, path: &str, scope: Option<&Scope>| {
        check(role, &root(), Path::new(path), scope, &ctx)
    };
    // Orchestrator: docs written, source denied with the class named, generated ignored.
    assert_eq!(
        verdict(Role::Orchestrator, "docs/x.md", None),
        Verdict::Allow
    );
    let Verdict::Deny { class, reason } = verdict(Role::Orchestrator, "src/lib.rs", None) else {
        panic!("source must be denied");
    };
    assert_eq!(class, Class::Source);
    assert!(
        reason.contains("source files are read-only for the orchestrator role"),
        "{reason}"
    );
    assert_eq!(
        verdict(Role::Orchestrator, "target/x.rs", None),
        Verdict::Ignore
    );
    // D3: an unknown class is writable by the orchestrator (only the code classes stay shut).
    assert_eq!(
        verdict(Role::Orchestrator, "Procfile", None),
        Verdict::Allow
    );
    assert!(matches!(
        verdict(Role::Orchestrator, "src/lib.rs", None),
        Verdict::Deny {
            class: Class::Source,
            ..
        }
    ));
    // A given scope limits the orchestrator too.
    assert!(matches!(
        verdict(Role::Orchestrator, "README.md", Some(&scope)),
        Verdict::Deny {
            class: Class::Docs,
            ..
        }
    ));
    // Coder: inside the scope written, outside refused even for an allowed class.
    assert_eq!(
        verdict(Role::Coder, "src/policy/class.rs", Some(&scope)),
        Verdict::Allow
    );
    assert_eq!(
        verdict(Role::Coder, "docs/a.md", Some(&scope)),
        Verdict::Allow
    );
    let Verdict::Deny { class, reason } = verdict(Role::Coder, "src/run.rs", Some(&scope)) else {
        panic!("outside the scope must be denied");
    };
    assert_eq!(class, Class::Source);
    assert!(reason.contains("outside the write scope"), "{reason}");
    assert!(matches!(
        verdict(Role::Coder, "docs/sub/a.md", Some(&scope)),
        Verdict::Deny { .. }
    ));
    // Overlap of scope and class: a scoped secret or vcs path stays denied.
    let wide = Scope::parse(r#"{"write": ["**"]}"#).unwrap();
    assert!(matches!(
        verdict(Role::Coder, ".env", Some(&wide)),
        Verdict::Deny {
            class: Class::Secret,
            ..
        }
    ));
    assert!(matches!(
        verdict(Role::Coder, ".git/config", Some(&wide)),
        Verdict::Deny {
            class: Class::Vcs,
            ..
        }
    ));
    // A coder with no scope writes no code.
    let Verdict::Deny { reason, .. } = verdict(Role::Coder, "src/lib.rs", None) else {
        panic!("a coder without a scope must be denied");
    };
    assert!(reason.contains("no write scope"), "{reason}");
    // Writer and the read-only roles.
    assert_eq!(verdict(Role::Writer, "docs/a.md", None), Verdict::Allow);
    assert!(matches!(
        verdict(Role::Writer, "src/a.rs", None),
        Verdict::Deny { .. }
    ));
    assert!(matches!(
        verdict(Role::Scout, "docs/a.md", None),
        Verdict::Deny { .. }
    ));
    assert!(matches!(
        verdict(Role::Reviewer, "a.txt", None),
        Verdict::Deny { .. }
    ));
    // Outside the root: never in scope.
    assert!(matches!(
        verdict(Role::Coder, "../x/src/policy/a.rs", Some(&wide)),
        Verdict::Deny { .. }
    ));
}

#[test]
fn scope_parses_json_globs_and_rejects_bad_input() {
    let scope = Scope::parse(r#"{"write": ["crates/common/**"]}"#).unwrap();
    assert_eq!(scope.write, ["crates/common/**"]);
    assert!(scope.allows(&root(), Path::new("crates/common/src/a.rs")));
    assert!(scope.allows(&root(), Path::new(r"crates\common\src\a.rs")));
    assert!(!scope.allows(&root(), Path::new("crates/bot/src/a.rs")));
    assert!(!scope.allows(&root(), Path::new("crates/common/../bot/a.rs")));
    assert_eq!(
        scope.allows(&root(), Path::new("CRATES/common/a.rs")),
        cfg!(windows)
    );
    assert!(Scope::parse("not json").is_err());
    assert!(Scope::parse(r#"{"write": ["a/[b"]}"#).is_err());
    assert!(Scope::parse(r#"{"write": "a"}"#).is_err());
    assert!(Scope::parse(r#"{}"#).unwrap().write.is_empty());
}

#[test]
fn a_bracketed_literal_scope_entry_allows_that_exact_path() {
    let scope = Scope::parse(r#"{"write": ["app/[id]/page.tsx", "src/*.rs"]}"#).unwrap();
    assert!(scope.allows(&root(), Path::new("app/[id]/page.tsx")));
    assert!(scope.allows(&root(), Path::new(r"app\[id]\page.tsx")));
    assert!(!scope.allows(&root(), Path::new("app/[id]/other.tsx")));
    assert!(scope.allows(&root(), Path::new("src/a.rs")));
    assert!(!scope.allows(&root(), Path::new("src/sub/a.rs")));
}

#[test]
fn reads_deny_secrets_to_all_and_agent_state_to_every_child() {
    for role in Role::ALL {
        assert!(matches!(
            check_read(role, Class::Secret),
            Verdict::Deny {
                class: Class::Secret,
                ..
            }
        ));
        for class in [Class::Source, Class::Docs, Class::Vcs, Class::Unknown] {
            assert_eq!(check_read(role, class), Verdict::Allow, "{}", role.id());
        }
    }
    assert_eq!(
        check_read(Role::Orchestrator, Class::AgentState),
        Verdict::Allow
    );
    for role in [Role::Scout, Role::Coder, Role::Reviewer, Role::Writer] {
        let Verdict::Deny { class, reason } = check_read(role, Class::AgentState) else {
            panic!("{} must not read agent state", role.id());
        };
        assert_eq!(class, Class::AgentState);
        assert_eq!(
            reason,
            format!(
                "agent_state files are not readable by the {} role",
                role.id()
            )
        );
    }
}

/// O.R3 (ROADMAP D9/D10): the guard registry. Ids unique and found by `guard`; the tag a rule
/// ends in parses back to its ids; the guards every role states cover every role, and only the
/// writing roles carry `file_write`/`worktree`.
#[test]
fn the_guard_registry_and_its_tags() {
    let ids: Vec<&str> = GUARDS.iter().map(|g| g.id).collect();
    let mut unique = ids.clone();
    unique.sort();
    unique.dedup();
    assert_eq!(unique.len(), ids.len(), "{ids:?}");
    for g in GUARDS {
        assert_eq!(guard(g.id), Some(&g));
        assert!(!g.enforced_by.is_empty() && !g.roles.is_empty(), "{}", g.id);
        assert_eq!(
            guard_tags(&format!("rule. {}", guard_tag(g.id))),
            vec![g.id]
        );
    }
    assert_eq!(guard("ruleless"), None);
    assert_eq!(guard_tag("tools"), "[guard: tools]");
    assert_eq!(guard_tags("a [guard: x] b [guard:  y ] c"), vec!["x", "y"]);
    assert!(guard_tags("no tag, [guard: open").is_empty());
    for id in ["file_read", "tools", "language", "shell"] {
        assert_eq!(guard(id).unwrap().roles, &Role::ALL, "{id}");
    }
    // O.M7d: the merge gate is the orchestrator's alone (only it has merge_branch).
    assert_eq!(
        guard(common::policy::GUARD_MERGE).unwrap().roles,
        &[Role::Orchestrator]
    );
    for id in ["file_write", "worktree"] {
        assert_eq!(
            guard(id).unwrap().roles,
            &[Role::Orchestrator, Role::Coder, Role::Writer],
            "{id}"
        );
    }
    // A role is in file_write exactly when the matrix lets it write some class.
    for role in Role::ALL {
        let writes = Class::ALL
            .into_iter()
            .any(|c| matches!(may_write(role, c), Access::Allow | Access::Scoped));
        assert_eq!(
            guard("file_write").unwrap().roles.contains(&role),
            writes,
            "{}",
            role.id()
        );
        assert_eq!(Role::of(role.id()), Some(role));
    }
}

/// The role guidebook (docs/designs/role-guidebook.md D1, D7).
mod guidebook {
    use std::collections::BTreeSet;

    use common::policy::guidebook::{
        Action, Actor, GUARD_ROUTES, OWNER_ONLY, OWNER_TOOL_PREFIXES, authorized, entry, table,
    };
    use common::policy::{Access, Class, GUARDS, Role, Verdict, check_read, may_write};

    /// Stand-in for `harness::roles::spec(role).offers(name)` (common cannot depend on it).
    fn offers(role: Role, name: &str) -> bool {
        match name {
            "read_files" => true,
            "write_file" => matches!(role, Role::Orchestrator | Role::Coder | Role::Writer),
            "merge_main" | "agent" => role == Role::Orchestrator,
            _ => false,
        }
    }

    const TOOLS: &[&str] = &[
        "read_files",
        "write_file",
        "merge_main",
        "agent",
        "browser",
        "browser_setup",
        "gemini-subagent__gemini_subagent",
        "roblox__find",
    ];

    fn roles_of(actors: &[Actor]) -> Vec<Role> {
        actors
            .iter()
            .filter_map(|a| match a {
                Actor::Role(r) => Some(*r),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn write_and_read_agree_with_the_matrix_for_every_class_and_role() {
        for class in Class::ALL {
            let w = authorized(&Action::Write(class), &offers);
            let r = authorized(&Action::Read(class), &offers);
            for role in Role::ALL {
                assert_eq!(
                    roles_of(&w).contains(&role),
                    may_write(role, class) != Access::Deny,
                    "write {} {}",
                    class.id(),
                    role.id()
                );
                assert_eq!(
                    roles_of(&r).contains(&role),
                    check_read(role, class) == Verdict::Allow,
                    "read {} {}",
                    class.id(),
                    role.id()
                );
            }
        }
        let w = |c| authorized(&Action::Write(c), &offers);
        assert_eq!(w(Class::Secret), [Actor::Owner]);
        assert_eq!(
            authorized(&Action::Read(Class::Secret), &offers),
            [Actor::Owner]
        );
        assert_eq!(w(Class::AgentState), [Actor::Tool("notebook")]);
        assert_eq!(w(Class::Vcs), [Actor::Tool("git")]);
        // Least privileged first: writer before coder before orchestrator.
        assert_eq!(
            w(Class::Docs),
            [
                Actor::Role(Role::Writer),
                Actor::Role(Role::Coder),
                Actor::Role(Role::Orchestrator)
            ]
        );
        assert_eq!(
            authorized(&Action::Read(Class::Source), &offers),
            [
                Actor::Role(Role::Scout),
                Actor::Role(Role::Reviewer),
                Actor::Role(Role::Writer),
                Actor::Role(Role::Coder),
                Actor::Role(Role::Orchestrator)
            ]
        );
    }

    #[test]
    fn tools_route_to_their_offering_roles_the_browser_or_the_owner() {
        assert_eq!(
            authorized(&Action::Tool("merge_main"), &offers),
            [Actor::Role(Role::Orchestrator)]
        );
        assert_eq!(
            authorized(&Action::Tool("browser"), &offers),
            [Actor::Browser]
        );
        assert_eq!(
            authorized(&Action::Tool("roblox__find"), &offers),
            [Actor::Owner]
        );
        let unknown = Action::Guard {
            id: "shell",
            kind: "shell:nope",
        };
        assert!(authorized(&unknown, &offers).is_empty());
        // A kind under the wrong guard id is not a route.
        let wrong = Action::Guard {
            id: "merge",
            kind: "shell:deploy",
        };
        assert!(authorized(&wrong, &offers).is_empty());
    }

    fn all_actions() -> Vec<Action<'static>> {
        let mut out: Vec<Action> = TOOLS.iter().map(|t| Action::Tool(t)).collect();
        for c in Class::ALL {
            out.push(Action::Write(c));
            out.push(Action::Read(c));
        }
        out.extend(GUARD_ROUTES.iter().map(|r| Action::Guard {
            id: r.id,
            kind: r.kind,
        }));
        out
    }

    #[test]
    fn every_action_has_an_actor() {
        for action in all_actions() {
            assert!(
                !authorized(&action, &offers).is_empty(),
                "no actor for {}",
                action.key()
            );
        }
        // Every route belongs to a built guard, kinds are unique and prefixed with their id.
        let mut kinds = BTreeSet::new();
        for r in GUARD_ROUTES {
            assert!(GUARDS.iter().any(|g| g.id == r.id), "{}", r.kind);
            assert!(r.kind.starts_with(&format!("{}:", r.id)), "{}", r.kind);
            assert!(kinds.insert(r.kind), "duplicate {}", r.kind);
        }
        // Every built guard has at least one route.
        for g in GUARDS {
            assert!(GUARD_ROUTES.iter().any(|r| r.id == g.id), "{}", g.id);
        }
    }

    #[test]
    fn owner_only_actions_are_the_known_list() {
        let got: BTreeSet<String> = all_actions()
            .into_iter()
            .filter(|a| authorized(a, &offers) == [Actor::Owner])
            .map(|a| {
                let key = a.key();
                match OWNER_TOOL_PREFIXES.iter().find(|p| key.starts_with(*p)) {
                    Some(p) => format!("{p}*"),
                    None => key,
                }
            })
            .collect();
        let want: BTreeSet<String> = OWNER_ONLY.iter().map(|s| s.to_string()).collect();
        assert_eq!(got, want);
    }

    #[test]
    fn a_role_card_lists_what_it_may_and_who_may_instead() {
        let card = entry(Role::Writer, TOOLS, &offers);
        assert!(card.may.contains(&"write:docs".to_string()));
        let source = card
            .may_not
            .iter()
            .find(|d| d.action == "write:source")
            .expect("writer may not write source");
        assert_eq!(source.authorized, [Actor::Role(Role::Coder)]);
        let text = card.render();
        assert!(text.starts_with("role writer\nmay: "), "{text}");
        assert!(text.contains("- write:source -> coder\n"), "{text}");
        assert!(text.contains("- write:secret -> owner\n"), "{text}");
        assert!(
            text.contains("- write:agent_state -> tool:notebook\n"),
            "{text}"
        );
        let all = table(TOOLS, &offers);
        for role in Role::ALL {
            assert!(
                all.contains(&format!("role {}\n", role.id())),
                "{}",
                role.id()
            );
        }
    }
}
