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
    repo.run(&[
        "link",
        "basis",
        "linear-model",
        "depends_on",
        "waveform",
        "--reason",
        "由基准工况的波形推断",
    ]);
    let revised = repo.json(&[
        "edit",
        "linear-model",
        "--scope",
        "限幅未动作",
        "--status",
        "accepted",
        "--origin",
        "inference",
        "--reason",
        "与小扰动工况的波形一致",
    ]);
    assert_eq!(revised["id"], "linear-model");
    assert_eq!(revised["scope"], "限幅未动作");
    assert_eq!(revised["decision_reason"], "与小扰动工况的波形一致");
    assert!(
        !repo
            .run(&["check"])
            .contains("no cited source or supporting relation")
    );
}

#[test]
fn admission_bounds_prose_and_requires_real_sources_or_premises() {
    let repo = Worktree::new();
    repo.run(&["init"]);
    let report = (0..50)
        .map(|index| format!("{index} 经仿真校验的电流峰值"))
        .collect::<Vec<_>>()
        .join(", ");
    repo.fails(&["note", &report], "statement exceeds 256");
    repo.fails(&["note", "| 工况 | 峰值 |"], "must be prose");
    repo.fails(
        &["add", "claim", "r", "简述", "--scope", &report],
        "scope exceeds 256",
    );
    repo.fails(
        &["add", "claim", "r", "简述", "--author", "记录人\n第二段"],
        "author must be one line",
    );
    let too_long = "峰".repeat(257);
    repo.fails(
        &["note", &too_long],
        "statement exceeds 256 Unicode characters",
    );
    assert_eq!(repo.json(&["find"]), serde_json::json!([]));
    repo.run(&[
        "add",
        "claim",
        "lead",
        "限流动作改变振荡幅值",
        "--scope",
        "小信号 工况",
    ]);
    repo.fails(
        &[
            "add",
            "claim",
            "duplicate",
            " 限流动作改变振荡幅值  ",
            "--scope",
            "小信号  工况",
        ],
        "duplicate node lead",
    );
    repo.fails(
        &["edit", "lead", "--origin", "observation"],
        "source with a locator",
    );
    repo.run(&["cite", "lead", "waveform.out", "--loc", "0.5–1 s"]);
    repo.fails(
        &["edit", "lead", "--origin", "observation"],
        "cannot resolve local source",
    );
    fs::write(repo.root().join("waveform.out"), "time,current\n0.5,0.7\n").unwrap();
    repo.run(&["edit", "lead", "--origin", "observation"]);
    let forged = serde_json::json!({"kind":"repository","path":"waveform.out","blob":"a".repeat(40),"locator":"0.5 s","verified":true}).to_string();
    repo.fails(
        &["edit", "lead", "--source-json", &forged],
        "content hash does not match",
    );
    let external = r#"{"kind":"external","uri":"https://example.invalid/paper","locator":"Fig. 3","verified":true}"#;
    repo.fails(
        &["edit", "lead", "--source-json", external],
        "external sources must remain pending",
    );
    repo.run(&["add", "claim", "model", "限流时小信号模型适用范围收窄"]);
    repo.fails(
        &["edit", "model", "--origin", "inference"],
        "requires a directed depends_on relation",
    );
    repo.fails(
        &["challenge", "model", "lead", "--reason", &report],
        "relation reason exceeds 256",
    );
    repo.run(&[
        "link",
        "premise",
        "model",
        "depends_on",
        "lead",
        "--reason",
        "实测响应与线性预测分离",
    ]);
    repo.run(&["edit", "model", "--origin", "inference"]);
    assert_eq!(repo.json(&["show", "model"])["origin"], "inference");
}

#[test]
fn migration_preserves_legacy_records_and_diagnoses_both_namespaces() {
    let repo = Worktree::new();
    repo.run(&["init"]);
    fs::write(repo.root().join(".sci-git/format.json"), r#"{"version":1}"#).unwrap();
    let original = serde_json::json!({"id":"old","kind":"claim","statement":"现象\n第二段","status":"accepted","decision_reason":"已记录"}).to_string();
    let path = repo.root().join(".sci-git/nodes/old.json");
    fs::write(&path, &original).unwrap();
    assert_eq!(repo.json(&["show", "old"])["statement"], "现象\n第二段");
    repo.fails(&["note", "新猜想"], "run sci-git migrate");
    assert_eq!(repo.json(&["migrate"])["format"], 2);
    assert_eq!(fs::read_to_string(&path).unwrap(), original);
    let diagnostic = repo.cli(&["check", "--json"]);
    assert!(!diagnostic.status.success());
    let notes: Value = serde_json::from_slice(&diagnostic.stdout).unwrap();
    assert!(
        notes
            .as_array()
            .unwrap()
            .iter()
            .any(|note| note["record"] == "old" && note["blocking"] == true)
    );
    repo.run(&[
        "edit",
        "old",
        "--statement",
        "现象发生于限流投入后",
        "--status",
        "proposed",
        "--reason",
        "等待定位波形",
    ]);
    fs::write(repo.root().join(".sci-git/nodes/notes.md"), "unrecognized").unwrap();
    repo.fails(&["check"], "unexpected entry");
    repo.git(&["add", ".sci-git"]);
    repo.git(&["commit", "-qm", "malformed layout"]);
    repo.fails(&["check", "--at", "HEAD"], "unexpected entry");
}

#[test]
fn constraint_approval_checks_a_signed_candidate_and_ignores_self_reported_authority() {
    let repo = Worktree::new();
    repo.run(&["init"]);
    repo.run(&[
        "add",
        "judgment",
        "period",
        "控制周期为 50 μs",
        "--class",
        "constraint",
        "--author",
        "human",
    ]);
    repo.fails(
        &[
            "edit",
            "period",
            "--status",
            "accepted",
            "--reason",
            "Agent 自拟周期",
        ],
        "independent approval",
    );
    repo.git(&["add", ".sci-git"]);
    repo.git(&["commit", "-qm", "proposal"]);
    let base = repo.git(&["rev-parse", "HEAD"]);
    let path = repo.root().join(".sci-git/nodes/period.json");
    let mut candidate = repo.json(&["show", "period"]);
    candidate["status"] = "accepted".into();
    candidate["decision_reason"] = "采样周期经工程审查".into();
    candidate["authority"] = "trusted".into();
    fs::write(&path, candidate.to_string()).unwrap();
    repo.fails(&["check"], "unknown field `authority`");
    candidate.as_object_mut().unwrap().remove("authority");
    fs::write(&path, candidate.to_string()).unwrap();
    assert_eq!(repo.json(&["show", "period"])["status"], "proposed");
    repo.git(&["commit", "-qam", "unapproved candidate"]);
    let review = repo.cli(&["check", "--base", &base, "--at", "HEAD", "--json"]);
    assert!(!review.status.success());
    assert!(String::from_utf8_lossy(&review.stdout).contains("independent approval"));

    let approver = tempfile::tempdir().unwrap();
    let key = approver.path().join("signing-key");
    stdout(
        Command::new("ssh-keygen")
            .args(["-q", "-t", "ed25519", "-N", "", "-f"])
            .arg(&key)
            .output()
            .unwrap(),
    );
    let signers = approver.path().join("allowed_signers");
    let public = fs::read_to_string(key.with_extension("pub")).unwrap();
    fs::write(&signers, format!("reviewer {}\n", public.trim())).unwrap();
    let signers = signers.to_str().unwrap();
    repo.fails(
        &[
            "check",
            "--base",
            &base,
            "--at",
            "HEAD",
            "--allowed-signers",
            signers,
        ],
        "no SSH approval signature",
    );
    let native_keygen = std::env::var_os("SystemRoot")
        .map(std::path::PathBuf::from)
        .map(|path| path.join("System32/OpenSSH/ssh-keygen.exe"))
        .filter(|path| path.is_file());
    let program = native_keygen
        .as_deref()
        .and_then(Path::to_str)
        .unwrap_or("ssh-keygen");
    repo.git(&[
        "-c",
        "gpg.format=ssh",
        "-c",
        &format!("gpg.ssh.program={program}"),
        "-c",
        &format!("user.signingkey={}", key.display()),
        "commit",
        "-S",
        "--allow-empty",
        "-qm",
        "approve candidate tree",
    ]);
    repo.run(&[
        "check",
        "--base",
        &base,
        "--at",
        "HEAD",
        "--allowed-signers",
        signers,
    ]);
    assert_eq!(
        repo.json(&[
            "show",
            "period",
            "--at",
            "HEAD",
            "--allowed-signers",
            signers
        ])["status"],
        "accepted"
    );
    fs::write(signers, "").unwrap();
    repo.fails(
        &[
            "check",
            "--base",
            &base,
            "--at",
            "HEAD",
            "--allowed-signers",
            signers,
        ],
        "verify candidate against the independent approval keys",
    );
}

#[test]
fn local_confirmation_is_visible_in_later_sessions_and_bound_to_the_constraint() {
    let repo = Worktree::new();
    repo.run(&["init"]);
    repo.run(&[
        "add",
        "judgment",
        "period",
        "控制周期为 50 μs",
        "--class",
        "constraint",
        "--scope",
        "投运控制器",
    ]);
    let repository = sci_git::Repository::discover(repo.root()).unwrap();
    let reading = repository.load().unwrap();
    repository
        .confirm_local_constraint(reading.node("period").unwrap(), "周期经台架确认".to_owned())
        .unwrap();
    repo.run(&["check"]);
    assert_eq!(repo.json(&["show", "period"])["status"], "accepted");
    assert_eq!(
        repo.json(&["find", "period", "--status", "accepted"])[0]["id"],
        "period"
    );
    assert_eq!(
        repo.json(&["trace", "period"])["nodes"][0]["node"]["status"],
        "accepted"
    );
    assert_eq!(
        repo.json(&["context", "period"])["nodes"][0]["node"]["status"],
        "accepted"
    );
    repo.run(&["note", "弱电网工况下可能出现低频振荡"]);
    repo.git(&["add", ".sci-git"]);
    repo.git(&["commit", "-qm", "record local constraints"]);
    assert_eq!(repo.json(&["show", "period"])["status"], "accepted");
    assert_eq!(
        repo.json(&["show", "period", "--at", "HEAD"])["status"],
        "proposed"
    );
    let check = repo.cli(&["check", "--at", "HEAD"]);
    assert!(!check.status.success());
    assert!(String::from_utf8_lossy(&check.stdout).contains("independent approval"));

    let path = repo.root().join(".sci-git/nodes/period.json");
    let mut raw: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    raw["scope"] = "所有工况".into();
    fs::write(&path, raw.to_string()).unwrap();
    assert_eq!(repo.json(&["show", "period"])["status"], "proposed");
    let check = repo.cli(&["check"]);
    assert!(!check.status.success());
    assert!(String::from_utf8_lossy(&check.stdout).contains("confirmation in the TUI"));
}

#[test]
fn scopes_closure_retains_deferred_guesses_and_requires_a_reopening_trigger() {
    let repo = Worktree::new();
    repo.run(&["init"]);
    repo.run(&["add", "claim", "limit", "限流投入后振荡幅值增长"]);
    repo.run(&["add", "claim", "guess", "换流器之间可能存在耦合"]);
    fs::write(repo.root().join("waveform.out"), "time,current\n0.5,0.7\n").unwrap();
    repo.run(&["cite", "limit", "waveform.out", "--loc", "0.5–1 s"]);
    repo.run(&[
        "disposition",
        "closed",
        "limit",
        "closed-limit",
        "本工况已有充分依据",
        "--scope",
        "跌落 20%",
        "--reason",
        "电流波形呈振幅增长",
        "--residual",
        "跌落 40% 待查",
        "--reopen-when",
        "同工况出现衰减波形",
        "--source",
        "waveform.out",
        "--loc",
        "0.5–1 s",
    ]);
    repo.run(&[
        "disposition",
        "deferred",
        "guess",
        "defer-guess",
        "本阶段暂缓追查耦合",
        "--reason",
        "本轮整定不取决于该机理",
    ]);
    assert_eq!(repo.json(&["show", "guess"])["status"], "proposed");
    repo.git(&["add", ".sci-git", "waveform.out"]);
    repo.git(&["commit", "-qm", "record scoped decisions"]);
    let baseline = repo.git(&["rev-parse", "HEAD"]);
    let initial = repo.json(&["context", "limit", "--limit", "1", "--at", &baseline]);
    assert!(
        repo.git(&["status", "--porcelain", "--untracked-files=all"])
            .is_empty()
    );
    assert_eq!(initial["dispositions"][0]["scope"], "跌落 20%");
    assert_eq!(
        initial["dispositions"][0]["disposition"]["residual"],
        "跌落 40% 待查"
    );
    repo.fails(
        &[
            "edit",
            "closed-limit",
            "--status",
            "proposed",
            "--reason",
            "还需要更严谨",
        ],
        "record a new judgment",
    );
    repo.fails(
        &[
            "disposition",
            "reopened",
            "limit",
            "again",
            "重新检查",
            "--previous",
            "closed-limit",
            "--reason",
            "还需要更严谨",
        ],
        "cited source or trigger node",
    );
    let forged = repo.root().join(".sci-git/nodes/forged-open.json");
    fs::write(
        &forged,
        serde_json::json!({
            "id":"forged-open", "kind":"judgment", "statement":"还需要更严谨", "status":"accepted",
            "decision_reason":"继续扫描", "scope":"跌落 20%",
            "disposition":{"kind":"reopened", "target":"limit", "previous":"closed-limit"}
        })
        .to_string(),
    )
    .unwrap();
    assert!(!repo.cli(&["check"]).status.success());
    assert_eq!(
        repo.json(&["trace", "limit"])["dispositions"][0]["id"],
        "closed-limit"
    );
    fs::remove_file(forged).unwrap();
    repo.run(&["cite", "limit", "waveform.out", "--loc", "1–2 s"]);
    assert!(
        repo.run(&["check", "--base", &baseline])
            .contains("Review what expected and contrary results could change")
    );
    repo.run(&["add", "claim", "unlocated", "复测工况待核对"]);
    repo.run(&["cite", "unlocated", "missing.out", "--loc", "0.5 s"]);
    repo.fails(
        &[
            "disposition",
            "reopened",
            "limit",
            "invalid",
            "拟复核振荡",
            "--previous",
            "closed-limit",
            "--reason",
            "疑似出现反例",
            "--trigger",
            "unlocated",
        ],
        "cannot resolve local source",
    );
    repo.run(&["add", "claim", "counter", "复测发现同工况下振荡衰减"]);
    repo.run(&["cite", "counter", "waveform.out", "--loc", "1–2 s"]);
    repo.run(&[
        "disposition",
        "reopened",
        "limit",
        "reopen-limit",
        "复核限流后振荡响应",
        "--previous",
        "closed-limit",
        "--reason",
        "复测出现相反结果",
        "--trigger",
        "counter",
    ]);
    let reopened = repo.json(&["trace", "limit"]);
    assert_eq!(reopened["dispositions"][0]["id"], "reopen-limit");
    assert_eq!(
        reopened["dispositions"][0]["disposition"]["previous"],
        "closed-limit"
    );
    assert_eq!(
        repo.json(&["trace", "limit", "--at", &baseline])["dispositions"][0]["id"],
        "closed-limit"
    );
    assert_eq!(
        repo.json(&["trace", "guess"])["dispositions"][0]["id"],
        "defer-guess"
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
