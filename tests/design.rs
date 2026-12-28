use std::collections::{BTreeMap, BTreeSet};

use unask::{Certificate, Error, Limits, Program, Value, compile, compile_with};

const SPEAKER: &str = include_str!("../examples/speaker.unask");
const CINEMA: &str = include_str!("../examples/cinema.unask");
const ENCORE: &str = include_str!("../examples/encore.unask");
const SEATS: &str = include_str!("../examples/seats.unask");

fn verify(program: &Program) -> Program {
    let original = program.certificate();
    let json = serde_json::to_string_pretty(original).unwrap();
    let certificate: Certificate = serde_json::from_str(&json).unwrap();
    assert_eq!(original, &certificate);
    certificate
        .verify(Some(&original.source), true, &Limits::default())
        .unwrap()
}

fn impossible(source: &str, plan: Option<&str>) -> String {
    let err = compile_with(source, plan, &Limits::default()).unwrap_err();
    let Error::Impossible { reason } = err else {
        panic!("{err}")
    };
    reason
}

#[test]
fn speaker_picks_a_winner_and_opposites_have_identical_transcripts() {
    let program = verify(&compile(SPEAKER).unwrap());
    assert_eq!(program.certificate().worlds.len(), 8);
    assert_eq!(program.certificate().cost, 1);
    for bits in 0..8 {
        let votes = [1, 2, 4].map(|mask| bits & mask != 0);
        let run = |values: [bool; 3]| {
            let ballot = Value::Tuple(values.map(Value::Bool).to_vec());
            program
                .run(&BTreeMap::from([("vote".into(), ballot)]))
                .unwrap()
        };
        let trace = run(votes);
        assert_eq!(trace, run(votes.map(|b| !b)));
        assert_eq!(trace.exchanges.len(), 1);
        assert_eq!(trace.exchanges[0].question.to_string(), "agree(Ada, Bo)");
        let chosen = if votes[0] == votes[1] { 0 } else { 2 };
        assert_eq!(
            trace.result,
            Value::Symbol(["Ada", "Bo", "Cy"][chosen].into())
        );
        assert_eq!(votes[chosen], votes.into_iter().filter(|v| *v).count() >= 2);
    }
}

#[test]
fn majority_itself_would_expose_a_shadow() {
    let source = SPEAKER.replace("offer p : Juror when vote(p) == won", "return won");
    let reason = impossible(&source, None);
    for text in [
        "shadow of vote",
        "World A",
        "World B",
        "requires true",
        "requires false",
    ] {
        assert!(reason.contains(text), "{reason}");
    }
}

#[test]
fn cinema_reads_the_guide_then_exactly_one_card() {
    let program = verify(&compile(CINEMA).unwrap());
    assert_eq!(program.certificate().cost, 3);
    for extra in [false, true] {
        for blue in [false, true] {
            let run = |lives| {
                program
                    .run(&BTreeMap::from([
                        ("extra".into(), Value::Bool(extra)),
                        ("extraIsBlue".into(), Value::Bool(blue)),
                        ("lives".into(), Value::Bool(lives)),
                    ]))
                    .unwrap()
            };
            let trace = run(false);
            assert_eq!(trace, run(true));
            assert_eq!(trace.result, Value::Bool(extra));
            assert_eq!(trace.cost, 3);
            assert_eq!(trace.exchanges.len(), 2);
            assert_eq!(trace.exchanges[0].question.name, "guide");
            assert_eq!(
                trace.exchanges[1].question.name,
                if blue { "blue" } else { "red" }
            );
        }
    }
}

#[test]
fn encore_counts_every_table_and_keeps_five_distinct_vetoes_per_reply() {
    let (program, stats) = compile_with(ENCORE, None, &Limits::default()).unwrap();
    assert_eq!(
        (stats.worlds, stats.tables, stats.feasible_tables),
        (12, 4096, 480)
    );
    let program = verify(&program);
    let mut possible = BTreeMap::<_, BTreeSet<_>>::new();
    for veto in 1..=6 {
        for heads in [false, true] {
            let trace = program
                .run(&BTreeMap::from([
                    ("veto".into(), Value::Int(veto)),
                    ("heads".into(), Value::Bool(heads)),
                ]))
                .unwrap();
            assert_eq!(trace.cost, 1);
            assert_ne!(trace.result, Value::Int(veto));
            let bit = program
                .send("cue", &[Value::Int(veto), Value::Bool(heads)])
                .unwrap();
            assert_eq!(bit, &trace.exchanges[0].reply);
            let mut band = program.session();
            band.reply(bit).unwrap();
            assert_eq!(band.finish().unwrap(), trace);
            possible
                .entry(trace.exchanges[0].reply.clone())
                .or_default()
                .insert(veto);
        }
    }
    assert_eq!(possible.len(), 2);
    assert!(possible.values().all(|songs| songs.len() == 5));
}

#[test]
fn a_private_draw_helps_only_if_the_sender_can_see_it() {
    for source in [ENCORE.to_string(), ENCORE.replace("draw heads : Bool", "")] {
        let reason = impossible(&source.replace("veto, heads", "veto"), None);
        assert!(reason.contains("0 of 64 sender tables work"), "{reason}");
        assert!(reason.contains("Cannot keep veto at least 5"), "{reason}");
    }
}

#[test]
fn calls_share_promises_but_intermediate_results_stay_private() {
    let reason = impossible(SEATS, Some("locate"));
    assert!(reason.contains("Cannot keep s at least 2"), "{reason}");
    assert!(reason.contains("result of (0, 0)"), "{reason}");
    let program = verify(&compile(SEATS).unwrap());
    for row in 0..=1 {
        for col in 0..=1 {
            let s = Value::Record(BTreeMap::from([
                ("row".into(), Value::Int(row)),
                ("col".into(), Value::Int(col)),
            ]));
            let trace = program.run(&BTreeMap::from([("s".into(), s)])).unwrap();
            assert_eq!(trace.result, Value::Bool(row == col));
            assert_eq!(trace.cost, 1);
            assert_eq!(trace.exchanges[0].question.name, "stripe");
        }
    }
}
