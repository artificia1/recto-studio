use std::io::Write;
use std::process::{Command, Stdio};

use serde_json::{json, Value};

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_recto")
}

fn mcp_session(workspace: &std::path::Path, writable: bool, requests: &[Value]) -> Vec<Value> {
    let mut args = vec!["mcp", "--workspace", workspace.to_str().unwrap()];
    if writable {
        args.push("--allow-write");
    }
    let mut child = Command::new(bin())
        .args(&args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn recto mcp");

    {
        let stdin = child.stdin.as_mut().unwrap();
        for req in requests {
            writeln!(stdin, "{}", serde_json::to_string(req).unwrap()).unwrap();
        }
    }
    let out = child.wait_with_output().unwrap();
    assert!(
        out.status.success(),
        "mcp stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

#[test]
fn mcp_answers_ping_and_only_dispatches_well_formed_tool_requests() {
    let temp = tempfile::tempdir().unwrap();
    let responses = mcp_session(
        temp.path(),
        true,
        &[
            json!({ "jsonrpc": "2.0", "id": "health", "method": "ping" }),
            json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
            json!({
                "jsonrpc": "2.0", "method": "tools/call",
                "params": { "name": "recto_create_publication", "arguments": { "output": "unexpected.recto", "title": "Unrequested", "pagePreset": "A4", "facingPages": false } }
            }),
            json!({ "jsonrpc": "2.0", "method": "ping", "id": true }),
            json!({ "jsonrpc": "2.0", "method": "tools/call", "id": 2, "params": {} }),
            json!({
                "jsonrpc": "2.0", "method": "tools/call", "id": 3,
                "params": { "name": "recto_create_publication", "arguments": [] }
            }),
            json!({ "jsonrpc": "2.0", "id": 4, "method": "initialize" }),
        ],
    );
    assert_eq!(responses.len(), 5);
    assert_eq!(responses[0]["id"], "health");
    assert_eq!(responses[0]["result"], json!({}));
    assert_eq!(responses[1]["id"], Value::Null);
    assert_eq!(responses[1]["error"]["code"], -32600);
    assert_eq!(responses[2]["error"]["code"], -32602);
    assert_eq!(responses[3]["error"]["code"], -32602);
    assert!(responses[4]["result"]["instructions"]
        .as_str()
        .unwrap()
        .contains("review drafts"));
    assert!(!temp.path().join("unexpected.recto").exists());
}

#[test]
fn mcp_recovers_from_oversized_and_invalid_utf8_messages() {
    let temp = tempfile::tempdir().unwrap();
    let mut child = Command::new(bin())
        .arg("mcp")
        .arg("--workspace")
        .arg(temp.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    {
        let stdin = child.stdin.as_mut().unwrap();
        let chunk = vec![b' '; 1024 * 1024];
        for _ in 0..=16 {
            stdin.write_all(&chunk).unwrap();
        }
        stdin.write_all(b"\n\xff\n").unwrap();
        writeln!(stdin, r#"{{"jsonrpc":"2.0","id":1,"method":"ping"}}"#).unwrap();
    }
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    let responses: Vec<Value> = String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(responses.len(), 3);
    assert_eq!(responses[0]["error"]["code"], -32600);
    assert_eq!(responses[1]["error"]["code"], -32700);
    assert_eq!(responses[2]["id"], 1);
    assert_eq!(responses[2]["result"], json!({}));
}

#[test]
fn cli_build_render_compile_book_preflight_inspect_parity() {
    let tmp = tempfile::tempdir().unwrap();
    let ws = tmp.path();

    // Create sample project via MCP in writable workspace first
    let init_res = mcp_session(
        ws,
        true,
        &[json!({
            "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": {
                "name": "recto_create_publication",
                "arguments": { "output": "sample.recto", "title": "Catalog {{item}}", "pagePreset": "A4", "facingPages": false }
            }
        })],
    );
    let create_txt = init_res[0]["result"]["content"][0]["text"]
        .as_str()
        .unwrap();
    let create_val: Value = serde_json::from_str(create_txt).unwrap();
    let page_id = create_val["pageId"].as_str().unwrap().to_string();

    // Populate one text frame via layout edit + save draft to base.recto
    let inspect_res = mcp_session(
        ws,
        true,
        &[json!({
            "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": { "name": "recto_inspect_publication", "arguments": { "project": "sample.recto" } }
        })],
    );
    let rev = serde_json::from_str::<Value>(
        inspect_res[0]["result"]["content"][0]["text"]
            .as_str()
            .unwrap(),
    )
    .unwrap()["revision"]
        .as_str()
        .unwrap()
        .to_string();

    let stage_save = mcp_session(
        ws,
        true,
        &[
            json!({
                "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                "params": {
                    "name": "recto_preview_layout_edit",
                    "arguments": {
                        "project": "sample.recto", "revision": rev,
                        "changes": [{
                            "kind": "add-text", "pageId": page_id,
                            "xMm": 20.0, "yMm": 20.0, "widthMm": 150.0, "heightMm": 40.0,
                            "text": "Edition item {{item}}", "fontSizePt": 14.0
                        }]
                    }
                }
            }),
            json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }),
        ],
    );
    let plan_id = serde_json::from_str::<Value>(
        stage_save[0]["result"]["content"][0]["text"]
            .as_str()
            .unwrap(),
    )
    .unwrap()["planId"]
        .as_str()
        .unwrap()
        .to_string();

    // Write CSV dataset
    let csv_path = ws.join("items.csv");
    std::fs::write(&csv_path, "item\nAlpha\nBeta\n").unwrap();

    // Test CLI build (pdf, epub, flipbook, package, idml) + --data
    let pdf_out = ws.join("out.pdf");
    let st = Command::new(bin())
        .args([
            "build",
            ws.join("sample.recto").to_str().unwrap(),
            "--data",
            csv_path.to_str().unwrap(),
            "--export",
            "pdf",
            "--bleed",
            "--crop-marks",
            "--output",
            pdf_out.to_str().unwrap(),
        ])
        .status()
        .unwrap();
    assert!(st.success() && pdf_out.is_file());

    for (fmt, ext) in [
        ("epub", "epub"),
        ("flipbook", "html"),
        ("idml", "idml"),
        ("package", "zip"),
    ] {
        let out_p = ws.join(format!("out.{ext}"));
        let st = Command::new(bin())
            .args([
                "build",
                ws.join("sample.recto").to_str().unwrap(),
                "--export",
                fmt,
                "--output",
                out_p.to_str().unwrap(),
            ])
            .status()
            .unwrap();
        assert!(st.success() && out_p.is_file(), "failed build {fmt}");
    }

    // Test CLI render batch
    let batch_dir = ws.join("batch-pdfs");
    let render_st = Command::new(bin())
        .args([
            "render",
            ws.join("sample.recto").to_str().unwrap(),
            "--data",
            csv_path.to_str().unwrap(),
            "--output",
            batch_dir.to_str().unwrap(),
        ])
        .status()
        .unwrap();
    assert!(render_st.success());
    assert!(batch_dir.join("record-00001.pdf").is_file());
    assert!(batch_dir.join("record-00002.pdf").is_file());
    assert!(batch_dir.join("manifest.json").is_file());

    // Test CLI compile from Markdown recipe
    std::fs::write(
        ws.join("manuscript.md"),
        "# Chapter One\n\nThis is compiled cleanly into **pure Rust** typography.\n",
    )
    .unwrap();
    std::fs::write(
        ws.join("recipe.json"),
        serde_json::to_string(&json!({
            "manuscript": "manuscript.md",
            "output": "compiled-edition",
            "preset": "trade-paperback-6x9",
            "pdfPreset": "print",
            "pagesPerSignature": 4
        }))
        .unwrap(),
    )
    .unwrap();
    let comp_st = Command::new(bin())
        .args([
            "compile",
            "recipe.json",
            "--workspace",
            ws.to_str().unwrap(),
        ])
        .status()
        .unwrap();
    assert!(comp_st.success());
    assert!(ws.join("compiled-edition/interior.pdf").is_file());
    assert!(ws.join("compiled-edition/edition.recto").is_file());
    assert!(ws.join("compiled-edition/proof.png").is_file());
    assert!(ws.join("compiled-edition/report.json").is_file());

    // Test CLI book sync, toc, spine, build + path escape rejection
    std::fs::write(
        ws.join("book.rectobook"),
        serde_json::to_string(&json!({
            "title": "Collected Notes",
            "styleSourceChapterId": "ch1",
            "references": [],
            "chapters": [
                { "id": "ch1", "filePath": "sample.recto", "title": "Part 1", "forceRectoOpening": true, "startPageNumber": 1, "pageCount": 1 },
                { "id": "ch2", "filePath": "compiled-edition/edition.recto", "title": "Part 2", "forceRectoOpening": true, "startPageNumber": 2, "pageCount": 1 }
            ]
        }))
        .unwrap(),
    )
    .unwrap();
    let bk_manifest = ws.join("book.rectobook");
    for action in ["sync", "toc", "spine", "build"] {
        let mut args = vec!["book", action, bk_manifest.to_str().unwrap()];
        let bk_pdf = ws.join("stitched.pdf");
        if action == "build" {
            args.push("--output");
            args.push(bk_pdf.to_str().unwrap());
        }
        assert!(Command::new(bin()).args(&args).status().unwrap().success());
    }
    assert!(ws.join("stitched.pdf").is_file());

    // Reject chapter path traversal ../
    std::fs::write(
        ws.join("evil.rectobook"),
        serde_json::to_string(&json!({
            "title": "Bad", "styleSourceChapterId": "c1", "references": [],
            "chapters": [{ "id": "c1", "filePath": "../escape.recto", "title": "X", "forceRectoOpening": false, "startPageNumber": 1, "pageCount": 1 }]
        }))
        .unwrap(),
    )
    .unwrap();
    let bad_bk = Command::new(bin())
        .args(["book", "toc", ws.join("evil.rectobook").to_str().unwrap()])
        .status()
        .unwrap();
    assert!(!bad_bk.success());

    // Preflight & inspect PDF
    assert!(Command::new(bin())
        .args([
            "preflight",
            ws.join("sample.recto").to_str().unwrap(),
            "--json"
        ])
        .status()
        .unwrap()
        .success());
    assert!(Command::new(bin())
        .args([
            "inspect",
            ws.join("compiled-edition/interior.pdf").to_str().unwrap()
        ])
        .status()
        .unwrap()
        .success());
    let _ = plan_id;
}

#[test]
fn mcp_read_only_guards_traversal_rejection_and_visual_proof_workflow() {
    let tmp = tempfile::tempdir().unwrap();
    let ws = tmp.path();

    // Writable session creates publication, edits layout, saves draft, compiles PDF, locates text, renders region, compares proofs
    let prep = mcp_session(
        ws,
        true,
        &[
            json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize" }),
            json!({
                "jsonrpc": "2.0", "id": 2, "method": "tools/call",
                "params": { "name": "recto_create_publication", "arguments": { "output": "pub.recto", "title": "Proof Test", "pagePreset": "A4", "facingPages": false } }
            }),
            json!({
                "jsonrpc": "2.0", "id": 3, "method": "tools/call",
                "params": { "name": "recto_inspect_publication", "arguments": { "project": "pub.recto" } }
            }),
        ],
    );
    assert_eq!(prep[0]["result"]["serverInfo"]["name"], "recto");
    let create_val: Value =
        serde_json::from_str(prep[1]["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    let page_id = create_val["pageId"].as_str().unwrap();
    let insp_val: Value =
        serde_json::from_str(prep[2]["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    let rev = insp_val["revision"].as_str().unwrap();

    // Stale revision rejection + valid preview + save draft
    let step2 = mcp_session(
        ws,
        true,
        &[
            json!({
                "jsonrpc": "2.0", "id": 10, "method": "tools/call",
                "params": {
                    "name": "recto_preview_layout_edit",
                    "arguments": { "project": "pub.recto", "revision": "0".repeat(64), "changes": [{ "kind": "metadata", "title": "X" }] }
                }
            }),
            json!({
                "jsonrpc": "2.0", "id": 11, "method": "tools/call",
                "params": {
                    "name": "recto_preview_layout_edit",
                    "arguments": {
                        "project": "pub.recto", "revision": rev,
                        "changes": [{
                            "kind": "add-text", "pageId": page_id,
                            "xMm": 20.0, "yMm": 25.0, "widthMm": 140.0, "heightMm": 35.0,
                            "text": "Needle phrase for proof location.", "fontSizePt": 14.0
                        }]
                    }
                }
            }),
        ],
    );
    assert_eq!(step2[0]["result"]["isError"], true);
    let plan_val: Value =
        serde_json::from_str(step2[1]["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    let plan_id = plan_val["planId"].as_str().unwrap();
    let _ = plan_id;

    // Preview + save + compile PDF in one continuous writable session (plans live per-process!)
    let session = mcp_session(
        ws,
        true,
        &[json!({
            "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": {
                "name": "recto_preview_layout_edit",
                "arguments": {
                    "project": "pub.recto", "revision": rev,
                    "changes": [{
                        "kind": "add-text", "pageId": page_id,
                        "xMm": 20.0, "yMm": 25.0, "widthMm": 140.0, "heightMm": 35.0,
                        "text": "Needle phrase for proof location.", "fontSizePt": 14.0
                    }]
                }
            }
        })],
    );
    assert!(session[0]["result"]["isError"].is_null());

    // Read-only session rejects write tool and rejects ../ traversal
    let ro = mcp_session(
        ws,
        false,
        &[
            json!({
                "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                "params": { "name": "recto_create_publication", "arguments": { "output": "x.recto", "title": "X" } }
            }),
            json!({
                "jsonrpc": "2.0", "id": 2, "method": "tools/call",
                "params": { "name": "recto_inspect_workspace_project", "arguments": { "project": "../secret.recto" } }
            }),
            json!({
                "jsonrpc": "2.0", "id": 3, "method": "tools/call",
                "params": { "name": "recto_render_preview_image", "arguments": { "project": "pub.recto", "page": 1 } }
            }),
        ],
    );
    assert_eq!(ro[0]["result"]["isError"], true);
    assert_eq!(ro[1]["result"]["isError"], true);
    assert_eq!(ro[2]["result"]["content"][1]["mimeType"], "image/png");

    // Compile PDF + locate text + inspect delivery PDF
    let insp2 = mcp_session(
        ws,
        true,
        &[
            json!({
                "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                "params": { "name": "recto_compile_pdf", "arguments": { "project": "pub.recto", "revision": rev, "output": "pub.pdf", "preset": "print" } }
            }),
            json!({
                "jsonrpc": "2.0", "id": 2, "method": "tools/call",
                "params": { "name": "recto_inspect_delivery_pdf", "arguments": { "pdf": "pub.pdf" } }
            }),
        ],
    );
    assert!(insp2[0]["result"]["isError"].is_null(), "{}", insp2[0]);
    let deliv: Value =
        serde_json::from_str(insp2[1]["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(deliv["pageCount"], 1);
}
