use std::collections::BTreeMap;

use unask::{Action, Certificate, Error, Limits, Value, compile};

const BASIC: &str = "
    plan p {
        hidden secret: Bool
        ask direct = secret
        ask expensive = secret cost 2
        return secret
    }
";

fn rejected(cert: Certificate, why: &str) {
    let error = cert.verify(None, false, &Limits::default()).unwrap_err();
    assert!(matches!(error, Error::Certificate(_)), "{error}");
    assert!(error.to_string().contains(why), "{error}");
}

#[test]
fn replay_checks_model_providers_partitions_leaves_and_cost() {
    let original = compile(BASIC).unwrap().certificate().clone();
    let mutate = |change: fn(&mut Certificate), why: &str| {
        let mut copy = original.clone();
        change(&mut copy);
        rejected(copy, why);
    };
    mutate(|c| c.worlds.swap(0, 1), "initial worlds");
    mutate(|c| c.providers[0].replies.swap(0, 1), "providers");
    mutate(|c| c.nodes[1].worlds.clear(), "surviving worlds");
    mutate(
        |c| c.nodes[1].action = Action::Return(Value::Bool(true)),
        "not acceptable",
    );
    mutate(|c| c.cost = 0, "wrong cost");
    mutate(|c| c.nodes.push(c.nodes[1].clone()), "unreachable");
    mutate(
        |c| {
            let Action::Ask { branches, .. } = &mut c.nodes[0].action else {
                panic!()
            };
            branches[0].next = 0;
        },
        "cycle",
    );
    mutate(
        |c| {
            let Action::Ask { branches, .. } = &mut c.nodes[0].action else {
                panic!()
            };
            branches[0].reply = branches[1].reply.clone();
        },
        "repeated reply",
    );
    mutate(
        |c| {
            let Action::Ask { provider, .. } = &mut c.nodes[0].action else {
                panic!()
            };
            *provider = usize::MAX;
        },
        "unknown question",
    );
    assert!(
        original
            .verify(Some("a different source"), false, &Limits::default())
            .is_err()
    );
}

#[test]
fn replay_enforces_privacy_even_with_correct_results() {
    let original = compile(BASIC).unwrap().certificate().clone();
    for (promise, why) in [
        ("keep secret at least 2", "Cannot keep"),
        ("shadow secret as not secret", "shadow of secret"),
    ] {
        let mut copy = original.clone();
        copy.source = BASIC.replace("return secret", &format!("{promise} return secret"));
        rejected(copy, why);
    }
}

#[test]
fn verifying_an_invented_sender_needs_no_search() {
    let program = compile("plan p { hidden b: Bool invent read(b) -> Bit return b }").unwrap();
    let original = program.certificate().clone();
    let limits = Limits {
        max_tables: 0,
        max_states: 0,
        ..Limits::default()
    };
    original.clone().verify(None, false, &limits).unwrap();
    let mut copy = original.clone();
    copy.senders[0].rows[0].reply = Value::Int(2);
    rejected(copy, "invalid row");
    let mut copy = original.clone();
    copy.senders[0].rows.swap(0, 1);
    rejected(copy, "invalid row");
    let mut copy = original;
    copy.senders[0].rows[0].reply = copy.senders[0].rows[1].reply.clone();
    rejected(copy, "providers");
}

#[test]
fn optimality_check_distinguishes_a_valid_more_expensive_tree() {
    let mut cert = compile(BASIC).unwrap().certificate().clone();
    let Action::Ask { provider, .. } = &mut cert.nodes[0].action else {
        panic!()
    };
    *provider = 1;
    cert.cost = 2;
    cert.clone()
        .verify(None, false, &Limits::default())
        .unwrap();
    let error = cert.verify(None, true, &Limits::default()).unwrap_err();
    assert!(error.to_string().contains("not optimal"));
}

#[test]
fn sessions_only_accept_possible_replies() {
    let program = compile(BASIC).unwrap();
    assert!(program.session().finish().is_err());
    let mut session = program.session();
    assert_eq!(session.question().unwrap().name, "direct");
    assert!(session.reply(&Value::Int(0)).is_err());
    session.reply(&Value::Bool(true)).unwrap();
    assert!(session.question().is_none());
    assert!(session.reply(&Value::Bool(false)).is_err());
    let transcript = session.finish().unwrap();
    assert_eq!(transcript.result, Value::Bool(true));
    assert_eq!(transcript.exchanges.len(), 1);
    assert!(program.run(&BTreeMap::new()).is_err());
    assert!(
        program
            .run(&BTreeMap::from([("typo".into(), Value::Bool(false))]))
            .is_err()
    );
}
