//! CodeStats features: the share of each row (`percent`), line bounds
//! (`min_lines` / `max_lines`), `.gitattributes` exclusions, and the Markdown
//! answer (`format`), with git's rules for `.gitattributes`.

use bricks_tools::code_stats::{CodeStatsProbe, CodeStatsTool};
use bricks_tools::permissions::AllowAll;
use bricks_tools::tool_report::ToolStatus;
use bricks_tools::{CostTracker, Extensions, Tool, ToolContext, ToolResult};
use serde_json::{Value, json};
use std::path::Path;
use std::sync::Arc;

fn ctx(dir: &Path) -> ToolContext {
    ToolContext {
        working_dir: dir.to_path_buf(),
        session_id: format!("code-stats-features-{}", uuid::Uuid::new_v4()),
        permissions: Arc::new(AllowAll),
        cost_tracker: Arc::new(CostTracker::new()),
        mcp_manager: None,
        extensions: Extensions::default(),
    }
}

async fn call(ctx: &ToolContext, input: Value) -> ToolResult {
    CodeStatsTool.execute(input, ctx).await
}

async fn stats(ctx: &ToolContext, input: Value) -> Value {
    let r = call(ctx, input).await;
    assert!(!r.is_error, "{}", r.content);
    serde_json::from_str(&r.content).expect("compact JSON")
}

fn write(dir: &Path, rel: &str, text: impl AsRef<[u8]>) {
    let p = dir.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, text).unwrap();
}

/// The result row whose `key` is `name` (`language` or `path`).
fn row<'a>(v: &'a Value, key: &str, name: &str) -> &'a Value {
    v["results"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r[key] == name)
        .unwrap_or_else(|| panic!("{name} missing: {v}"))
}

fn paths(v: &Value) -> Vec<String> {
    let mut out: Vec<String> = v["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["path"].as_str().unwrap().to_string())
        .collect();
    out.sort();
    out
}

fn percent(r: &Value) -> f64 {
    r["percent"]
        .as_f64()
        .unwrap_or_else(|| panic!("no percent: {r}"))
}

/// Rust (3 code, 1 comment, 1 blank) and Python (1 code): 4 code lines.
const RUST: &str = "// comment\nfn main() {\n\n    println!(\"hi\");\n}\n";
const PY: &str = "x = 1\n";

// ─── Percent of the code counted ────────────────────────────────────────────

#[tokio::test]
async fn percent_is_each_rows_share_of_the_code_counted() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    write(p, "main.rs", RUST);
    write(p, "tool.py", PY);
    let c = ctx(p);

    let v = stats(&c, json!({})).await;
    assert_eq!(percent(row(&v, "language", "Rust")), 75.0, "{v}");
    assert_eq!(percent(row(&v, "language", "Python")), 25.0, "{v}");

    let files = stats(&c, json!({"detail": "files"})).await;
    assert_eq!(percent(row(&files, "path", "main.rs")), 75.0, "{files}");
    assert_eq!(percent(row(&files, "path", "tool.py")), 25.0, "{files}");

    // The share is of all the code, not of the rows shown.
    let one = stats(&c, json!({"top_n": 1})).await;
    assert_eq!(one["results"].as_array().unwrap().len(), 1);
    assert_eq!(percent(&one["results"][0]), 75.0, "{one}");

    // A language filter: that language is the whole analysis.
    let only = stats(&c, json!({"language": "python"})).await;
    assert_eq!(percent(&only["results"][0]), 100.0, "{only}");
}

#[tokio::test]
async fn percent_is_zero_when_no_code_is_counted() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    write(p, "only_comments.rs", "// one\n// two\n");
    write(p, "blanks.py", "\n\n");
    let c = ctx(p);
    let v = stats(&c, json!({})).await;
    assert_eq!(v["totals"]["code"], 0, "{v}");
    for r in v["results"].as_array().unwrap() {
        assert_eq!(percent(r), 0.0, "{r}");
    }
    let files = stats(&c, json!({"detail": "files"})).await;
    for r in files["results"].as_array().unwrap() {
        assert_eq!(percent(r), 0.0, "{r}");
    }
    let empty = tempfile::tempdir().unwrap();
    let v = stats(&ctx(empty.path()), json!({})).await;
    assert_eq!(v["totals"]["code"], 0);
    assert_eq!(v["results"], json!([]));
}

#[tokio::test]
async fn percent_is_taken_after_the_line_bounds() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    write(p, "main.rs", RUST); // 5 lines
    write(p, "tool.py", PY); // 1 line, left out below
    let v = stats(&ctx(p), json!({"min_lines": 2})).await;
    assert_eq!(v["totals"]["code"], 3, "{v}");
    assert_eq!(percent(row(&v, "language", "Rust")), 100.0, "{v}");
    assert!(
        v["results"]
            .as_array()
            .unwrap()
            .iter()
            .all(|r| r["language"] != "Python"),
        "{v}"
    );
}

// ─── Line bounds ────────────────────────────────────────────────────────────

/// Three one-code-line files of 2, 5 and 10 lines.
fn sized_tree(p: &Path) {
    write(p, "a.rs", "fn a() {}\n".repeat(2));
    write(p, "b.rs", "fn b() {}\n".repeat(5));
    write(p, "c.rs", "fn c() {}\n".repeat(10));
}

#[tokio::test]
async fn line_bounds_leave_files_out_and_count_them() {
    let d = tempfile::tempdir().unwrap();
    sized_tree(d.path());
    let c = ctx(d.path());

    // Both bounds: only b.rs (5 lines) remains; a and c are outside.
    let v = stats(&c, json!({"min_lines": 3, "max_lines": 6})).await;
    assert_eq!(v["totals"]["files"], 1, "{v}");
    assert_eq!(v["totals"]["code"], 5, "{v}");
    assert_eq!(v["min_lines"], 3);
    assert_eq!(v["max_lines"], 6);
    assert_eq!(v["outside_line_bounds"], 2, "{v}");
    let files = stats(
        &c,
        json!({"min_lines": 3, "max_lines": 6, "detail": "files"}),
    )
    .await;
    assert_eq!(paths(&files), vec!["b.rs".to_string()], "{files}");
    assert_eq!(row(&files, "path", "b.rs")["code"], 5);

    // Bounds are inclusive: 2 and 10 lines stay in.
    let v = stats(&c, json!({"min_lines": 2, "max_lines": 10})).await;
    assert_eq!(v["totals"]["files"], 3, "{v}");
    assert_eq!(v["outside_line_bounds"], 0, "{v}");

    // One bound alone: the other is reported as null.
    let v = stats(&c, json!({"min_lines": 5})).await;
    assert_eq!(v["totals"]["files"], 2, "{v}");
    assert_eq!(v["outside_line_bounds"], 1);
    assert_eq!(v["max_lines"], Value::Null);
    let v = stats(&c, json!({"max_lines": 5})).await;
    assert_eq!(v["totals"]["files"], 2, "{v}");
    assert_eq!(v["outside_line_bounds"], 1);
    assert_eq!(v["min_lines"], Value::Null);

    // Zero is a valid bound and leaves nothing out.
    let v = stats(&c, json!({"min_lines": 0})).await;
    assert_eq!(v["totals"]["files"], 3, "{v}");

    // Without bounds, the answer has none of the bound fields.
    let v = stats(&c, json!({})).await;
    assert!(v.get("min_lines").is_none(), "{v}");
    assert!(v.get("max_lines").is_none(), "{v}");
    assert!(v.get("outside_line_bounds").is_none(), "{v}");
    assert_eq!(v["totals"]["files"], 3);
}

#[tokio::test]
async fn line_bounds_are_validated() {
    let d = tempfile::tempdir().unwrap();
    sized_tree(d.path());
    let c = ctx(d.path());
    for (input, needle) in [
        (json!({"min_lines": 5, "max_lines": 2}), "min_lines"),
        (json!({"min_lines": -1}), "min_lines"),
        (json!({"max_lines": -3}), "max_lines"),
        (json!({"min_lines": "3"}), "min_lines"),
    ] {
        let r = call(&c, input.clone()).await;
        assert!(r.is_error, "{input} accepted: {}", r.content);
        assert!(r.content.contains(needle), "{input}: {}", r.content);
    }
}

#[tokio::test]
async fn analyses_with_and_without_bounds_do_not_share_an_answer() {
    let d = tempfile::tempdir().unwrap();
    sized_tree(d.path());
    let c = ctx(d.path());
    // Two concurrent calls that differ only by a bound: a shared analysis
    // would give both the same totals.
    let (low, high) = tokio::join!(
        call(&c, json!({"min_lines": 6})),
        call(&c, json!({"max_lines": 2})),
    );
    let low: Value = serde_json::from_str(&low.content).unwrap();
    let high: Value = serde_json::from_str(&high.content).unwrap();
    assert_eq!(low["totals"]["code"], 10, "min 6 keeps c.rs only: {low}");
    assert_eq!(high["totals"]["code"], 2, "max 2 keeps a.rs only: {high}");
}

// ─── .gitattributes ─────────────────────────────────────────────────────────

#[tokio::test]
async fn gitattributes_marks_generated_vendored_and_documentation() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    std::fs::create_dir_all(p.join(".git")).unwrap();
    write(
        p,
        ".gitattributes",
        "# generated code\n\
         gen/*.rs linguist-generated\n\
         vendor/** linguist-vendored\n\
         docs/*.md linguist-documentation\n\
         *.min.js linguist-generated=true\n\
         keep_eq.rs linguist-generated=false\n\
         keep_unset.rs -linguist-generated\n\
         keep_zero.rs linguist-vendored=0\n",
    );
    write(p, "src/main.rs", RUST);
    write(p, "gen/out.rs", "fn g() {}\n");
    write(p, "vendor/lib/x.js", "let v = 1;\n");
    write(p, "docs/guide.md", "# Guide\n");
    write(p, "bundle.min.js", "let b=1;\n");
    write(p, "keep_eq.rs", "fn k() {}\n");
    write(p, "keep_unset.rs", "fn u() {}\n");
    write(p, "keep_zero.rs", "fn z() {}\n");
    let c = ctx(p);

    let v = stats(&c, json!({"detail": "files"})).await;
    assert_eq!(
        v["gitattributes_excluded"],
        json!(["gen/*.rs", "vendor/**", "docs/*.md", "*.min.js"]),
        "{v}"
    );
    assert_eq!(
        paths(&v),
        vec![
            "keep_eq.rs".to_string(),
            "keep_unset.rs".to_string(),
            "keep_zero.rs".to_string(),
            "src/main.rs".to_string(),
        ],
        "{v}"
    );
    assert_eq!(v["totals"]["files"], 4, "{v}");
    assert_eq!(v["partial"], false, "{v}");
    assert!(v.get("outside_line_bounds").is_none());
}

#[tokio::test]
async fn gitattributes_are_read_up_to_the_folder_holding_git_only() {
    let d = tempfile::tempdir().unwrap();
    let outer = d.path();
    // A .gitattributes above the repository must be ignored.
    write(outer, ".gitattributes", "outside.rs linguist-generated\n");
    let repo = outer.join("repo");
    std::fs::create_dir_all(repo.join(".git")).unwrap();
    write(&repo, ".gitattributes", "inside.rs linguist-generated\n");
    write(&repo, "inside.rs", "fn i() {}\n");
    write(&repo, "outside.rs", "fn o() {}\n");
    write(&repo, "sub/inside.rs", "fn i() {}\n");
    write(&repo, "sub/outside.rs", "fn o() {}\n");
    // Paths are shown from the working directory: the repository here.
    let c = ctx(&repo);

    // The repository root: its own pattern applies (by name, at any depth),
    // the outer one does not.
    let v = stats(&c, json!({"detail": "files"})).await;
    assert_eq!(
        paths(&v),
        vec!["outside.rs".to_string(), "sub/outside.rs".to_string()],
        "{v}"
    );
    assert_eq!(v["gitattributes_excluded"], json!(["inside.rs"]), "{v}");

    // A subfolder: the repository's .gitattributes is read (it is the
    // parent up to `.git`), the outer one still is not.
    let v = stats(&c, json!({"path": "sub", "detail": "files"})).await;
    assert_eq!(paths(&v), vec!["sub/outside.rs".to_string()], "{v}");
    assert_eq!(v["gitattributes_excluded"], json!(["inside.rs"]), "{v}");

    // Without a repository, the folder's own .gitattributes applies.
    let plain = outer.join("plain");
    write(&plain, ".gitattributes", "gone.rs linguist-generated\n");
    write(&plain, "gone.rs", "fn g() {}\n");
    write(&plain, "kept.rs", "fn k() {}\n");
    let v = stats(&ctx(outer), json!({"path": "plain", "detail": "files"})).await;
    assert_eq!(paths(&v), vec!["plain/kept.rs".to_string()], "{v}");
}

#[tokio::test]
async fn gitattributes_patterns_of_a_parent_match_by_name_below_it() {
    // A basename pattern in the repository's .gitattributes applies to the
    // files of a subfolder, as git does.
    let d = tempfile::tempdir().unwrap();
    let repo = d.path().join("repo");
    std::fs::create_dir_all(repo.join(".git")).unwrap();
    write(&repo, ".gitattributes", "*.gen.rs linguist-generated\n");
    write(&repo, "sub/x.gen.rs", "fn x() {}\n");
    write(&repo, "sub/y.rs", "fn y() {}\n");
    let v = stats(&ctx(&repo), json!({"path": "sub", "detail": "files"})).await;
    assert_eq!(paths(&v), vec!["sub/y.rs".to_string()], "{v}");
}

#[tokio::test]
async fn bug_parent_slash_pattern_is_relative_to_the_repository() {
    // git: `gen/*.rs` in repo/.gitattributes means repo/gen/*.rs only, so
    // repo/sub/gen/two.rs is counted when analysing repo/sub.
    let d = tempfile::tempdir().unwrap();
    let repo = d.path().join("repo");
    std::fs::create_dir_all(repo.join(".git")).unwrap();
    write(&repo, ".gitattributes", "gen/*.rs linguist-generated\n");
    write(&repo, "gen/one.rs", "fn one() {}\n");
    write(&repo, "sub/gen/two.rs", "fn two() {}\n");
    write(&repo, "sub/keep.rs", "fn keep() {}\n");
    let v = stats(&ctx(&repo), json!({"path": "sub", "detail": "files"})).await;
    assert_eq!(
        paths(&v),
        vec!["sub/gen/two.rs".to_string(), "sub/keep.rs".to_string()],
        "{v}"
    );
}

#[tokio::test]
async fn bug_a_later_unset_line_undoes_an_earlier_one() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    std::fs::create_dir_all(p.join(".git")).unwrap();
    write(
        p,
        ".gitattributes",
        "*.rs linguist-generated\nkeep.rs -linguist-generated\n",
    );
    write(p, "gen.rs", "fn g() {}\n");
    write(p, "keep.rs", "fn k() {}\n");
    let v = stats(&ctx(p), json!({"detail": "files"})).await;
    assert_eq!(paths(&v), vec!["keep.rs".to_string()], "{v}");
}

#[tokio::test]
async fn a_pattern_git_would_refuse_is_warned_and_not_listed() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    std::fs::create_dir_all(p.join(".git")).unwrap();
    // An unclosed alternation is refused by the glob builder; `a[b` is a
    // literal name for git, so it is listed and excludes nothing here.
    write(
        p,
        ".gitattributes",
        "a{b linguist-generated\na[b linguist-generated\n",
    );
    write(p, "a.rs", "fn a() {}\n");
    let v = stats(&ctx(p), json!({})).await;
    let listed: Vec<&str> = v["gitattributes_excluded"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|x| x.as_str())
        .collect();
    assert_eq!(listed, vec!["a[b"], "{v}");
    assert!(
        causes(&v).contains(&"gitattributes_pattern".to_string()),
        "{v}"
    );
    assert_eq!(v["totals"]["files"], 1, "{v}");
}

fn causes(v: &Value) -> Vec<String> {
    v["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|w| w["cause"].as_str().unwrap().to_string())
        .collect()
}

// ─── Markdown answer ────────────────────────────────────────────────────────

#[tokio::test]
async fn markdown_is_a_table_and_the_json_stays_as_metadata() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    write(p, "main.rs", RUST);
    write(p, "tool.py", PY);
    let c = ctx(p);

    let md = call(&c, json!({"format": "markdown"})).await;
    assert!(!md.is_error, "{}", md.content);
    assert!(
        md.content
            .contains("| Language | Files | Code | Comments | Blanks | Lines | % |"),
        "{}",
        md.content
    );
    assert!(
        md.content.contains("| Rust | 1 | 3 | 1 | 1 | 5 | 75.0 |"),
        "{}",
        md.content
    );
    assert!(
        md.content.contains("| Python | 1 | 1 | 0 | 0 | 1 | 25.0 |"),
        "{}",
        md.content
    );
    assert!(md.content.contains("2 files, 6 lines"), "{}", md.content);
    assert!(
        !md.content.trim_start().starts_with('{'),
        "not JSON: {}",
        md.content
    );

    // The metadata is the same JSON the default format answers with.
    let json_answer = stats(&c, json!({})).await;
    assert_eq!(md.metadata.as_ref(), Some(&json_answer));
    let explicit = stats(&c, json!({"format": "json"})).await;
    assert_eq!(explicit, json_answer);
}

#[tokio::test]
async fn markdown_by_file_and_its_notes() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    write(p, "main.rs", RUST);
    write(p, "tool.py", PY);
    write(p, "gen/out.rs", "fn g() {}\n");
    std::fs::create_dir_all(p.join(".git")).unwrap();
    write(p, ".gitattributes", "gen/*.rs linguist-generated\n");
    write(p, "big.rs", "fn b() {}\n".repeat(40));
    let c = ctx(p);

    let r = call(
        &c,
        json!({"format": "markdown", "detail": "files", "top_n": 1, "max_lines": 10}),
    )
    .await;
    assert!(!r.is_error, "{}", r.content);
    assert!(
        r.content
            .contains("| File | Language | Code | Comments | Blanks | Lines | % |"),
        "{}",
        r.content
    );
    assert!(
        r.content
            .contains("| main.rs | Rust | 3 | 1 | 1 | 5 | 75.0 |"),
        "{}",
        r.content
    );
    assert!(
        r.content.contains("1 more rows not shown."),
        "{}",
        r.content
    );
    assert!(
        r.content.contains("Left out by .gitattributes: gen/*.rs."),
        "{}",
        r.content
    );
    assert!(
        r.content
            .contains("1 files outside the line bounds left out."),
        "{}",
        r.content
    );
}

#[tokio::test]
async fn markdown_summary_has_totals_and_no_table() {
    let d = tempfile::tempdir().unwrap();
    write(d.path(), "main.rs", RUST);
    let r = call(
        &ctx(d.path()),
        json!({"format": "markdown", "detail": "summary"}),
    )
    .await;
    assert!(!r.is_error, "{}", r.content);
    assert!(
        r.content.contains("1 files") || r.content.contains("1 file"),
        "{}",
        r.content
    );
    assert!(!r.content.contains("| Language"), "{}", r.content);
}

#[tokio::test]
async fn format_is_json_or_markdown_only() {
    let d = tempfile::tempdir().unwrap();
    write(d.path(), "main.rs", RUST);
    let c = ctx(d.path());
    for f in ["xml", "csv", "html"] {
        let r = call(&c, json!({"format": f})).await;
        assert!(r.is_error, "{f} accepted: {}", r.content);
        assert!(r.content.contains("format"), "{f}: {}", r.content);
    }
    // Trimmed, and the empty value is the default.
    assert!(!call(&c, json!({"format": " markdown "})).await.is_error);
    assert!(!call(&c, json!({"format": ""})).await.is_error);
}

#[tokio::test]
async fn bug_pipe_in_a_file_name_is_escaped_in_the_table() {
    let d = tempfile::tempdir().unwrap();
    write(d.path(), "a|b.rs", "fn a() {}\n");
    let r = call(
        &ctx(d.path()),
        json!({"format": "markdown", "detail": "files"}),
    )
    .await;
    assert!(r.content.contains(r"a\|b.rs"), "{}", r.content);
}

// ─── Tool description and schema ────────────────────────────────────────────

#[test]
fn schema_and_description_name_the_new_inputs() {
    let tool = CodeStatsTool;
    let schema = tool.input_schema();
    let props = &schema["properties"];
    assert_eq!(
        props["detail"]["enum"],
        json!(["summary", "languages", "dirs", "files"])
    );
    assert_eq!(props["dir_depth"]["minimum"], 1);
    assert_eq!(props["dir_depth"]["default"], 1);
    assert_eq!(props["min_lines"]["minimum"], 0);
    assert_eq!(props["max_lines"]["minimum"], 0);
    assert_eq!(props["max_file_size"]["type"], "integer");
    assert_eq!(props["max_file_size"]["minimum"], 0);
    assert_eq!(props["timeout_secs"]["type"], "number");
    assert_eq!(props["timeout_secs"]["exclusiveMinimum"], 0);
    assert_eq!(props["timeout_secs"]["maximum"], 600);
    assert_eq!(props["code_only"]["type"], "boolean");
    assert_eq!(props["no_tests"]["type"], "boolean");
    assert_eq!(props["tracked_only"]["type"], "boolean");
    assert_eq!(props["changed"]["type"], "boolean");
    assert_eq!(props["git_ref"]["type"], "string");
    assert_eq!(props["format"]["enum"], json!(["json", "markdown"]));
    assert_eq!(props["format"]["default"], "json");
    let text = tool.description();
    for word in [
        "0.3.1",
        "percent",
        "dirs",
        "dir_depth",
        "code_only",
        "no_tests",
        "tracked_only",
        "changed",
        "git_ref",
        ".kodestatsignore",
        "min_lines",
        "max_lines",
        "max_file_size",
        "timeout_secs",
        "gitattributes",
        "markdown",
        "top_n",
    ] {
        assert!(text.contains(word), "description lacks {word}: {text}");
    }
}

#[tokio::test]
async fn directory_grouping_supports_depth_and_markdown() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    write(p, "root.rs", RUST);
    write(p, "src/a/one.rs", "fn one() {}\nfn two() {}\n");
    write(p, "src/b/two.rs", "fn three() {}\n");
    write(p, "tests/t.rs", "fn t() {}\n");
    let c = ctx(p);

    let d1 = stats(&c, json!({"detail": "dirs"})).await;
    assert_eq!(d1["detail"], "dirs");
    assert_eq!(row(&d1, "directory", "src")["files"], 2);
    assert_eq!(row(&d1, "directory", "src")["code"], 3);
    assert_eq!(row(&d1, "directory", ".")["code"], 3);
    assert_eq!(row(&d1, "directory", "tests")["code"], 1);

    let d2 = stats(&c, json!({"detail": "dirs", "dir_depth": 2})).await;
    assert_eq!(row(&d2, "directory", "src/a")["code"], 2);
    assert_eq!(row(&d2, "directory", "src/b")["code"], 1);

    let bad = call(&c, json!({"detail": "dirs", "dir_depth": 0})).await;
    assert!(bad.is_error && bad.content.contains("dir_depth"));

    let md = call(&c, json!({"detail": "dirs", "format": "markdown"})).await;
    assert!(!md.is_error, "{}", md.content);
    assert!(
        md.content
            .contains("| Directory | Files | Code | Comments | Blanks | Lines | % |"),
        "{}",
        md.content
    );
    assert!(md.content.contains("| src | 2 | 3 |"), "{}", md.content);
}

#[tokio::test]
async fn code_only_no_tests_and_kodestatsignore_filter_correctly() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    write(p, "src/lib.rs", RUST);
    write(p, "README.md", "# Title\n\nBody.\n");
    write(p, "config.toml", "key = \"value\"\n");
    write(p, "tests/integration.rs", "fn t1() {}\n");
    write(p, "src/lib.test.ts", "const x = 1;\n");
    write(p, "src/lib_test.py", "x = 1\n");
    write(p, "ignored_by_ks.rs", "fn ig() {}\n");
    write(p, ".kodestatsignore", "ignored_by_ks.rs\n");
    let c = ctx(p);

    let code_only = stats(&c, json!({"code_only": true, "detail": "files"})).await;
    let code_paths = paths(&code_only);
    assert!(
        !code_paths.contains(&"README.md".to_string()),
        "{code_paths:?}"
    );
    assert!(
        !code_paths.contains(&"config.toml".to_string()),
        "{code_paths:?}"
    );
    assert!(
        code_paths.contains(&"src/lib.rs".to_string()),
        "{code_paths:?}"
    );
    assert!(
        !code_paths.contains(&"ignored_by_ks.rs".to_string()),
        "{code_paths:?}"
    );

    let no_tests = stats(
        &c,
        json!({"code_only": true, "no_tests": true, "detail": "files"}),
    )
    .await;
    assert_eq!(paths(&no_tests), vec!["src/lib.rs".to_string()]);
}

#[tokio::test]
async fn git_scoped_filters_work_and_fail_outside_repo() {
    let non_repo = tempfile::tempdir().unwrap();
    write(non_repo.path(), "a.rs", RUST);
    for req in [
        json!({"tracked_only": true}),
        json!({"changed": true}),
        json!({"git_ref": "HEAD"}),
    ] {
        let r = call(&ctx(non_repo.path()), req.clone()).await;
        assert!(
            r.is_error,
            "{req} should fail outside git repo: {}",
            r.content
        );
    }
    let bad_flag = call(&ctx(non_repo.path()), json!({"git_ref": "--exec=evil"})).await;
    assert!(bad_flag.is_error && bad_flag.content.contains("git_ref"));

    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    let run_git = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(p)
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
    };
    run_git(&["init"]);
    run_git(&["config", "user.email", "test@example.com"]);
    run_git(&["config", "user.name", "Test"]);
    write(p, "main.rs", "fn main() {}\n");
    write(p, "keep.rs", "fn keep() {}\n");
    run_git(&["add", "main.rs", "keep.rs"]);
    run_git(&["commit", "-m", "init"]);

    write(p, "untracked.rs", "fn extra() {}\n");
    let c = ctx(p);

    let tracked = stats(&c, json!({"tracked_only": true, "detail": "files"})).await;
    assert_eq!(
        paths(&tracked),
        vec!["keep.rs".to_string(), "main.rs".to_string()]
    );

    // Clean working tree + untracked file:
    let changed_all = stats(&c, json!({"changed": true, "detail": "files"})).await;
    assert_eq!(paths(&changed_all), vec!["untracked.rs".to_string()]);

    write(p, "main.rs", "fn main() {}\nfn two() {}\n");
    let changed_tracked = stats(
        &c,
        json!({"changed": true, "tracked_only": true, "detail": "files"}),
    )
    .await;
    assert_eq!(paths(&changed_tracked), vec!["main.rs".to_string()]);

    run_git(&["add", "main.rs", "untracked.rs"]);
    run_git(&["commit", "-m", "second"]);
    let since_prev = stats(&c, json!({"git_ref": "HEAD~1", "detail": "files"})).await;
    assert_eq!(
        paths(&since_prev),
        vec!["main.rs".to_string(), "untracked.rs".to_string()]
    );

    let bad_rev = call(&c, json!({"git_ref": "nonexistent-ref-xyz"})).await;
    assert!(bad_rev.is_error && bad_rev.content.contains("unknown git revision"));
}

#[tokio::test]
async fn max_file_size_skips_oversized_files_without_reading_them() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    let small = "fn s() {}\n"; // 10 bytes
    let exact = "fn exact() {}\n"; // 14 bytes
    let large = "fn large() {\n    let x = 1;\n    let y = 2;\n}\n";
    write(p, "small.rs", small);
    write(p, "exact.rs", exact);
    write(p, "large.rs", large);
    write(p, "empty.rs", "");
    write(p, "ignored_big.xyz", "a".repeat(500));

    let opened = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let opened_hook = Arc::clone(&opened);
    let c = ctx(p);
    c.extensions.insert(CodeStatsProbe {
        opened: Some(Arc::new(move |path: &Path| {
            opened_hook
                .lock()
                .unwrap()
                .push(path.file_name().unwrap().to_string_lossy().into_owned());
        })),
        ..Default::default()
    });

    // Limit is inclusive: exact.rs (14 bytes) stays in; large.rs is skipped before read.
    let v = stats(&c, json!({"max_file_size": 14, "detail": "files"})).await;
    assert_eq!(v["max_file_size"], 14, "{v}");
    assert_eq!(v["oversized"], 1, "only code file large.rs counts: {v}");
    assert_eq!(v["partial"], false, "{v}");
    assert_eq!(
        paths(&v),
        vec![
            "empty.rs".to_string(),
            "exact.rs".to_string(),
            "small.rs".to_string()
        ],
        "{v}"
    );
    assert!(
        !opened.lock().unwrap().iter().any(|n| n == "large.rs"),
        "large.rs must not be read"
    );

    // Zero keeps only 0-byte files.
    let zero = stats(&c, json!({"max_file_size": 0, "detail": "files"})).await;
    assert_eq!(paths(&zero), vec!["empty.rs".to_string()], "{zero}");
    assert_eq!(zero["oversized"], 3, "{zero}");

    // Without max_file_size, the fields are absent.
    let unset = stats(&c, json!({})).await;
    assert!(unset.get("max_file_size").is_none(), "{unset}");
    assert!(unset.get("oversized").is_none(), "{unset}");

    // Markdown notes oversized exclusions.
    let md = call(&c, json!({"max_file_size": 14, "format": "markdown"})).await;
    assert!(!md.is_error, "{}", md.content);
    assert!(
        md.content.contains("1 files over max_file_size left out."),
        "{}",
        md.content
    );

    for bad in [json!({"max_file_size": -1}), json!({"max_file_size": "14"})] {
        let r = call(&c, bad.clone()).await;
        assert!(r.is_error, "{bad} accepted: {}", r.content);
        assert!(r.content.contains("max_file_size"), "{bad}: {}", r.content);
    }
}

#[tokio::test]
async fn timeout_secs_validation_and_expiration() {
    let d = tempfile::tempdir().unwrap();
    write(d.path(), "main.rs", RUST);
    let c = ctx(d.path());

    for bad in [
        json!({"timeout_secs": 0}),
        json!({"timeout_secs": -0.5}),
        json!({"timeout_secs": 600.5}),
        json!({"timeout_secs": "1.0"}),
    ] {
        let r = call(&c, bad.clone()).await;
        assert!(r.is_error, "{bad} accepted: {}", r.content);
        assert!(r.content.contains("timeout_secs"), "{bad}: {}", r.content);
    }

    // Force deterministic expiration after the walk via probe sleep.
    let slow = ctx(d.path());
    slow.extensions.insert(CodeStatsProbe {
        walked: Some(Arc::new(|| {
            std::thread::sleep(std::time::Duration::from_millis(60));
        })),
        ..Default::default()
    });
    let timed = call(&slow, json!({"timeout_secs": 0.02})).await;
    assert!(timed.is_error, "{}", timed.content);
    let rep = timed.to_report();
    assert_eq!(rep.status, ToolStatus::TimedOut, "{}", timed.content);
    assert!(rep.timeout.is_some());
    assert!(!timed.content.contains("\"totals\""), "{}", timed.content);
}

#[tokio::test]
async fn git_scoped_filters_respect_ignore_files() {
    let d = tempfile::tempdir().unwrap();
    let outer = d.path();
    let repo = outer.join("repo");
    std::fs::create_dir_all(repo.join("sub")).unwrap();
    let run_git = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(&repo)
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
    };
    run_git(&["init"]);
    run_git(&["config", "user.email", "test@example.com"]);
    run_git(&["config", "user.name", "Test"]);

    for f in [
        "keep.rs",
        "ks_ignored.rs",
        "tk_ignored.rs",
        "dot_ignored.rs",
        "sub/parent_ignored.rs",
        "sub/sub_keep.rs",
    ] {
        write(&repo, f, "fn f() {}\n");
    }
    run_git(&["add", "."]);
    run_git(&["commit", "-m", "init"]);

    write(&repo, ".kodestatsignore", "ks_ignored.rs\n");
    write(&repo, ".tokeignore", "tk_ignored.rs\n");
    write(&repo, ".ignore", "dot_ignored.rs\n");
    write(outer, ".kodestatsignore", "parent_ignored.rs\n");

    let c = ctx(&repo);
    let tracked = stats(&c, json!({"tracked_only": true, "detail": "files"})).await;
    assert_eq!(
        paths(&tracked),
        vec!["keep.rs".to_string(), "sub/sub_keep.rs".to_string()],
        "{tracked}"
    );

    // Modify ignored and kept files; changed only reports the non-ignored one.
    write(&repo, "ks_ignored.rs", "fn f() {}\nfn g() {}\n");
    write(&repo, "keep.rs", "fn f() {}\nfn g() {}\n");
    let changed = stats(&c, json!({"changed": true, "detail": "files"})).await;
    assert_eq!(paths(&changed), vec!["keep.rs".to_string()], "{changed}");

    // Single-file request under tracked_only also reports ignored warning.
    let single = stats(&c, json!({"path": "ks_ignored.rs", "tracked_only": true})).await;
    assert_eq!(single["totals"]["files"], 0, "{single}");
    assert!(
        causes(&single).contains(&"ignored".to_string()),
        "{single}"
    );
}
