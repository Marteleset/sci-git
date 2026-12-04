use serde_json::Value;
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};
use tempfile::TempDir;

struct Worktree {
    directory: TempDir,
}

impl Worktree {
    fn new() -> Self {
        let repo = Self {
            directory: tempfile::tempdir().unwrap(),
        };
        repo.git(&["init", "-q"]);
        repo.git(&["config", "user.name", "sci-git test"]);
        repo.git(&["config", "user.email", "test@example.invalid"]);
        repo.git(&["config", "commit.gpgsign", "false"]);
        repo.git(&["config", "core.autocrlf", "false"]);
        repo
    }

    fn root(&self) -> &Path {
        self.directory.path()
    }

    fn git(&self, args: &[&str]) -> String {
        stdout(
            Command::new("git")
                .current_dir(self.root())
                .args(args)
                .output()
                .unwrap(),
        )
        .trim()
        .into()
    }

    fn cli(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_sci-git"))
            .current_dir(self.root())
            .args(args)
            .output()
            .unwrap()
    }

    fn run(&self, args: &[&str]) -> String {
        stdout(self.cli(args))
    }

    fn json(&self, args: &[&str]) -> Value {
        let mut json_args = vec!["--json"];
        json_args.extend(args);
        serde_json::from_str(&self.run(&json_args)).unwrap()
    }

    fn fails(&self, args: &[&str], reason: &str) {
        let output = self.cli(args);
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(
            !output.status.success() && error.contains(reason),
            "{args:?}: {error}"
        );
    }
}

fn stdout(output: Output) -> String {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

#[test]
fn quick_commands_write_normal_records_and_return_ids() {
    let repo = Worktree::new();
    repo.run(&["init"]);
    let claim_id = repo.run(&["note", "振荡可能与锁相环带宽有关"]);
    let claim_id = claim_id.trim();
    let judgment = repo.json(&["note", "优先核对限流动作", "--judgment"]);
    let judgment_id = judgment["id"].as_str().unwrap();
    assert_eq!(judgment["kind"], "judgment");
    assert_eq!(judgment["status"], "proposed");
    let related = repo.json(&[
        "challenge",
        judgment_id,
        claim_id,
        "--reason",
        "确认限流是否触发",
    ]);
    assert_eq!(related["kind"], "challenges");
    assert_eq!(related["from"], judgment_id);
    let cite = ["cite", claim_id, "results/grid.out", "--loc", "0.5–1 s"];
    assert_eq!(repo.run(&cite).trim(), claim_id);
    repo.run(&cite);
    let claim = repo.json(&["show", claim_id]);
    assert_eq!(claim["status"], "proposed");
    let sources = claim["sources"].as_array().unwrap();
    assert_eq!(sources.len(), 1);
    assert_eq!(sources[0]["locator"], "0.5–1 s");
    assert_eq!(sources[0]["verified"], false);
    assert!(repo.run(&["trace", claim_id]).contains("确认限流是否触发"));
}

#[test]
fn imports_rsworks_and_preserves_a_citation_without_the_local_run() {
    let repo = Worktree::new();
    repo.run(&["init"]);
    repo.run(&["add", "claim", "limiter", "限流环节改变振荡响应"]);
    let export = tempfile::tempdir().unwrap();
    fs::write(export.path().join("manifest.json"), serde_json::json!({
        "schema_version": 1, "run_id": "old-run", "status": "partial", "record_count": 1,
        "started_at": "2026-12-01T12:00:00+08:00", "finished_at": "2026-12-01T12:01:00+08:00",
        "job": {"job_id": "limiter-search", "sources": {"openalex": {"query": "current limiting"}, "cnki": {"expression": "SU='限流'"}}},
        "errors": [{"source": "cnki", "message": "verification required"}]
    }).to_string()).unwrap();
    fs::write(export.path().join("records.jsonl"), serde_json::json!({
        "record_id": "openalex:W1", "title": "Current limiting", "doi": "10.0000/fixture",
        "abstract": "Example abstract", "source_ids": {"openalex": "W1"},
        "provenance": [{"source": "openalex", "query_text": "current limiting", "query_id": "limiter-search:openalex", "retrieved_at": "2026-12-01T12:01:00+08:00"}]
    }).to_string()).unwrap();
    let run = repo.run(&[
        "search",
        "import",
        export.path().to_str().unwrap(),
        "--node",
        "limiter",
    ]);
    let run = run.trim();
    let loaded = repo.json(&["search", "show", run]);
    assert_eq!(loaded["origin"]["run_id"], "old-run");
    assert_eq!(loaded["node"], "limiter");
    assert_eq!(loaded["status"], "partial");
    assert_eq!(loaded["records"][0]["record_id"], "openalex:W1");
    assert!(
        !repo
            .git(&["status", "--porcelain", "--untracked-files=all"])
            .contains(run)
    );

    let args = [
        "cite",
        "limiter",
        "--run",
        run,
        "--record",
        "openalex:W1",
        "--loc",
        "Fig. 4",
    ];
    let node = repo.json(&args);
    repo.run(&args);
    let source = &node["sources"][0];
    let path = source["path"].as_str().unwrap();
    assert!(path.starts_with("evidence/search/"));
    let evidence: Value =
        serde_json::from_slice(&fs::read(repo.root().join(path)).unwrap()).unwrap();
    assert_eq!(evidence["doi"], "10.0000/fixture");
    assert_eq!(evidence["provenance"][0]["query_text"], "current limiting");
    assert!(evidence.get("abstract").is_none());
    assert_eq!(source["verified"], false);
    assert!(source["blob"].is_string());
    assert_eq!(
        repo.json(&["show", "limiter"])["sources"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    fs::remove_file(repo.root().join(format!(".git/sci-git/search/{run}.json"))).unwrap();
    let trace = repo.run(&["trace", "limiter"]);
    assert!(trace.contains(path) && trace.contains("Fig. 4"));
    assert!(!repo.run(&["check"]).contains("source content has changed"));
}

#[test]
fn preserves_conflicts_and_intuitions_in_a_bounded_handoff() {
    let repo = Worktree::new();
    repo.run(&["init"]);
    repo.run(&["init"]);
    repo.run(&["add", "claim", "linear-model", "线性化模型预测振荡衰减"]);
    repo.run(&["add", "claim", "waveform", "PSCAD 波形中振荡幅值增长"]);
    repo.run(&["add", "judgment", "pll-lead", "值得扫查锁相环带宽"]);
    repo.run(&[
        "link",
        "growth",
        "waveform",
        "challenges",
        "linear-model",
        "--reason",
        "核对限幅动作",
    ]);
    repo.run(&[
        "link",
        "decay",
        "linear-model",
        "challenges",
        "waveform",
        "--reason",
        "核对扰动幅值",
    ]);

    let intuition = repo.json(&["show", "pll-lead"]);
    assert_eq!(intuition["status"], "proposed");
    assert!(intuition.get("sources").is_none());
    assert!(intuition.get("scope").is_none());
    let matches = repo.json(&["find", "锁相环", "--status", "proposed"]);
    assert_eq!(matches.as_array().unwrap().len(), 1);

    let trace = repo.json(&["trace", "linear-model", "--depth", "8"]);
    assert_eq!(trace["nodes"].as_array().unwrap().len(), 2);
    assert_eq!(trace["relations"].as_array().unwrap().len(), 2);
    assert_eq!(trace["truncated"], false);
    assert_eq!(trace, repo.json(&["trace", "linear-model", "--depth", "8"]));
    let bounded = repo.json(&["trace", "linear-model", "--limit", "1"]);
    assert_eq!(bounded["nodes"].as_array().unwrap().len(), 1);
    assert_eq!(bounded["truncated"], true);
    let handoff = repo.json(&["context", "linear-model", "--explore", "--limit", "3"]);
    assert!(
        handoff["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["node"]["id"] == "pll-lead" && entry["exploration"] == true)
    );
    assert!(
        handoff["relations"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["reason"] == "核对限幅动作")
    );
    assert!(
        repo.run(&["check"])
            .contains("waveform challenges linear-model")
    );

    repo.fails(
        &["edit", "linear-model", "--status", "accepted"],
        "record a reason",
    );
    let revised = repo.json(&[
        "edit",
        "linear-model",
        "--scope",
        "限幅未动作",
        "--status",
        "accepted",
        "--reason",
        "与小扰动工况的波形一致",
    ]);
    assert_eq!(revised["id"], "linear-model");
    assert_eq!(revised["scope"], "限幅未动作");
    assert_eq!(revised["decision_reason"], "与小扰动工况的波形一致");
    assert!(
        repo.run(&["check"])
            .contains("no cited source or supporting relation")
    );
}

#[test]
fn protects_record_structure_and_requires_reasons_for_hard_constraint_changes() {
    let repo = Worktree::new();
    repo.run(&["init"]);
    repo.fails(
        &[
            "add",
            "claim",
            "bad-id",
            "test",
            "--source",
            "../waveform.out",
        ],
        "invalid repository-relative path",
    );
    repo.run(&[
        "add",
        "judgment",
        "sampling",
        "控制周期为 50 μs",
        "--class",
        "constraint",
    ]);
    repo.fails(
        &["edit", "sampling", "--statement", "控制周期为 100 μs"],
        "record a reason",
    );
    repo.run(&[
        "edit",
        "sampling",
        "--statement",
        "控制周期为 100 μs",
        "--reason",
        "实测处理器时序",
    ]);
    repo.fails(&["add", "claim", "sampling", "duplicate"], "already exists");
    repo.fails(
        &[
            "link",
            "sampling",
            "sampling",
            "informs",
            "sampling",
            "--reason",
            "duplicate",
        ],
        "already exists",
    );
    repo.fails(
        &[
            "link", "dangling", "sampling", "informs", "missing", "--reason", "test",
        ],
        "unknown endpoint",
    );
    fs::write(
        repo.root().join(".sci-git/links/dangling.json"),
        r#"{"id":"dangling","from":"sampling","to":"missing","kind":"informs","reason":"test"}"#,
    )
    .unwrap();
    repo.fails(&["check"], "unknown endpoint");
}

#[test]
fn reads_history_and_checks_pinned_evidence_without_checking_out_refs() {
    let repo = Worktree::new();
    fs::write(repo.root().join(".gitattributes"), "*.out text eol=crlf\n").unwrap();
    fs::write(repo.root().join("weak grid.out"), "small-signal decay\r\n").unwrap();
    repo.git(&["add", "."]);
    repo.git(&["commit", "-qm", "evidence"]);
    let evidence = repo.git(&["rev-parse", "HEAD"]);
    let source = serde_json::json!({"kind": "repository", "path": "weak grid.out", "commit": evidence, "locator": "0.5 to 1 s", "verified": true}).to_string();
    repo.run(&["init"]);
    repo.run(&[
        "add",
        "claim",
        "decay",
        "扰动后振荡衰减",
        "--source-json",
        &source,
    ]);
    repo.git(&["add", ".sci-git"]);
    repo.git(&["commit", "-qm", "record claim"]);
    repo.git(&["branch", "first-record"]);
    assert!(!repo.run(&["check"]).contains("content has changed"));

    repo.run(&[
        "edit",
        "decay",
        "--scope",
        "限幅未动作",
        "--reason",
        "补充仿真工况",
    ]);
    repo.git(&["add", ".sci-git"]);
    repo.git(&["commit", "-qm", "scope"]);
    fs::write(repo.root().join("weak grid.out"), "amplitude increases\r\n").unwrap();
    assert!(repo.run(&["check"]).contains("content has changed"));
    assert!(
        !repo
            .run(&["check", "--at", "first-record"])
            .contains("content has changed")
    );

    let old = repo.json(&["show", "decay", "--at", "first-record"]);
    assert!(old.get("scope").is_none());
    let diff = repo.json(&["diff", "first-record", "HEAD"]);
    assert_eq!(diff["nodes"][0]["after"]["scope"], "限幅未动作");
    let initial = repo.json(&["diff", &evidence, "first-record"]);
    assert!(initial["nodes"][0]["before"].is_null());
    assert_eq!(repo.git(&["status", "--porcelain"]), "M \"weak grid.out\"");
}
