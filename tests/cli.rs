use std::io::Write;
use std::process::{Command, Stdio};

use serde_json::Value;

fn unask(args: &[&str], stdin: &str, success: bool) -> (String, String) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_unask"))
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(stdin.as_bytes())
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert_eq!(output.status.success(), success, "{output:?}");
    (
        String::from_utf8(output.stdout).unwrap(),
        String::from_utf8(output.stderr).unwrap(),
    )
}

#[test]
fn source_and_compiled_runs_produce_the_same_public_output() {
    let path = "examples/speaker.unask";
    let (json, _) = unask(&["compile", path, "--json"], "", true);
    let (verified, _) = unask(&["verify", "-", "--source", path, "--optimal"], &json, true);
    assert!(verified.contains("optimal worst-case cost 1"));
    let (compiled, _) = unask(
        &[
            "run",
            "-",
            "vote=[true,false,true]",
            "--trace",
            "--max-states",
            "0",
        ],
        &json,
        true,
    );
    let (source, _) = unask(
        &["run", path, "--world", "-", "--trace"],
        r#"{"vote":{"Ada":true,"Bo":false,"Cy":true}}"#,
        true,
    );
    assert_eq!(source, compiled);
    assert_eq!(source, "ask agree(Ada, Bo) -> false\nreturn Cy\ncost 1\n");
}

#[test]
fn interactive_execution_requires_only_replies() {
    let (output, prompts) = unask(
        &["run", "examples/cinema.unask", "--interactive"],
        "true\nfalse\n",
        true,
    );
    assert_eq!(prompts, "ask guide? ask blue? ");
    assert_eq!(output, "false\n");
    let (_, error) = unask(&["run", "examples/speaker.unask", "-i"], "123\n", false);
    assert!(error.contains("inconsistent"));
}

#[test]
fn the_sender_can_feed_a_separate_observer_one_bit() {
    let source = "examples/encore.unask";
    let (bit, private_errors) = unask(&["send", source, "cue"], "[1, true]\n", true);
    assert!(private_errors.is_empty());
    assert!(matches!(bit.as_str(), "0\n" | "1\n"));
    let (song, prompts) = unask(&["run", source, "--interactive"], &bit, true);
    assert_eq!(prompts, "ask cue? ");
    assert!((2..=6).contains(&song.trim().parse::<i64>().unwrap()));
    let (out, _) = unask(&["send", source, "cue"], "[1]", false);
    assert!(out.is_empty());
}

#[test]
fn json_transcript_never_contains_the_private_inputs() {
    let (trace, _) = unask(
        &[
            "run",
            "examples/encore.unask",
            "veto=1",
            "heads=true",
            "--json",
        ],
        "",
        true,
    );
    let json: Value = serde_json::from_str(&trace).unwrap();
    assert_eq!(json["exchanges"][0]["question"]["name"], "cue");
    assert_eq!(
        json["exchanges"][0]["question"]["args"],
        serde_json::json!([])
    );
    assert_ne!(json["result"], 1);
    for private in ["veto", "heads", "worlds"] {
        assert!(!trace.contains(private));
    }
}

#[test]
fn diagnostics_distinguish_invalid_impossible_and_unknown() {
    let (_, error) = unask(&["compile", "-"], "plan p {\n  return oops\n}\n", false);
    assert!(error.contains("-:2:10: unknown value 'oops'"), "{error}");
    assert!(error.contains('^'));
    let (_, error) = unask(
        &["check", "examples/seats.unask", "--plan", "locate"],
        "",
        false,
    );
    assert!(error.contains("impossible"));
    let (_, error) = unask(
        &["compile", "examples/encore.unask", "--max-tables", "64"],
        "",
        false,
    );
    assert!(error.contains("unknown:"));
    assert!(!error.contains("impossible"));
}
