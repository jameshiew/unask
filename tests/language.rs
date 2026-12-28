use std::collections::BTreeMap;
use std::time::Duration;

use unask::{Error, Limits, Value, compile, compile_with};

fn fails(source: &str, fragment: &str) {
    let error = compile(source).unwrap_err();
    assert!(
        error.to_string().contains(fragment),
        "expected {fragment:?} in {error} for {source}"
    );
}

#[test]
fn values_are_finite_and_structured() {
    let source = "
        type Pair = (Bit, Bit)
        type Ticket = { seat: Pair, valid: Bool }
        fn paid(t: Ticket) -> Bool = t.valid
        plan main {
            hidden t: Ticket
            where paid(t) and t.seat.0 != t.seat.1
            ask first = t.seat.0
            return { second: t.seat.1, signed: -2 }
        }
    ";
    let program = compile(source).unwrap();
    assert_eq!(program.certificate().worlds.len(), 2);
    let inputs = serde_json::from_str(r#"{"t":{"seat":[0,1],"valid":true}}"#).unwrap();
    let transcript = program.run(&inputs).unwrap();
    assert_eq!(transcript.result.to_string(), "{second: 1, signed: -2}");
    let impossible = serde_json::from_str(r#"{"t":{"seat":[0,0],"valid":true}}"#).unwrap();
    assert!(program.run(&impossible).is_err());
}

#[test]
fn total_tables_have_one_value_per_input_including_tuple_keys() {
    let source = "
        enum V { North, South }
        plan parity {
            hidden f : (V, Bit) -> Bool
            where count(f) == 2
            ask marked = f(North, 1)
            return f((North, 1))
        }
    ";
    let program = compile(source).unwrap();
    assert_eq!(program.certificate().worlds.len(), 6);
    let inputs = serde_json::from_str(r#"{"f":[false,true,true,false]}"#).unwrap();
    assert_eq!(program.run(&inputs).unwrap().result, Value::Bool(true));
}

#[test]
fn a_common_offer_is_free_and_declaration_order_breaks_ties() {
    let program = compile(
        "
        enum Color { Red, Green, Blue }
        plan colors {
            hidden color: Color
            where color != Green
            ask expensive = color cost 12
            offer paint: Color when paint != color
        }
    ",
    )
    .unwrap();
    assert_eq!(program.certificate().cost, 0);
    assert_eq!(
        program.session().finish().unwrap().result,
        Value::Symbol("Green".into())
    );
    let program = compile("plan p { hidden x: Bool ask a = not x ask b = x return x }").unwrap();
    assert_eq!(program.session().question().unwrap().name, "a");
}

#[test]
fn an_expensive_direct_observation_can_lose_to_cheaper_splits() {
    let program = compile(
        "
        plan p {
            hidden x : 0..3
            ask allAtOnce = x cost 7
            ask high = x / 2 cost 3
            ask low = x % 2 cost 2
            return x
        }
    ",
    )
    .unwrap();
    assert_eq!(program.certificate().cost, 5);
    assert_eq!(program.session().question().unwrap().name, "high");
    let large_cost = compile(
        "
        plan p {
            hidden x: 0..3
            ask expensive = x / 2 cost 18446744073709551615
            ask low = x % 2
            ask cheap = x
            return x
        }
    ",
    )
    .unwrap();
    assert_eq!(large_cost.certificate().cost, 1);
}

#[test]
fn draw_is_private_stable_and_not_filtered_by_where() {
    let program = compile(
        "
        plan toss {
            draw coin: Bool
            ask read = coin
            return (coin, coin)
        }
    ",
    )
    .unwrap();
    for _ in 0..16 {
        let trace = program.run(&BTreeMap::new()).unwrap();
        let value = trace.exchanges[0].reply.clone();
        assert_eq!(trace.result, Value::Tuple(vec![value; 2]));
    }
    fails(
        "plan x { draw d: Bool let b = not d where b return true }",
        "private draw",
    );
    fails(
        "plan x { hidden h: Bool where h and not h return true }",
        "no admissible worlds",
    );
}

#[test]
fn pure_functions_and_short_circuit_expressions() {
    let source = "
        fn cue(veto, heads) =
            if veto == 1 then 1 else if veto == 2 then 0 else if heads then 1 else 0
        fn play(bit) = if bit == 0 then 1 else 2
        plan band {
            hidden veto : 1..6
            draw heads : Bool
            ask phone = cue(veto, heads)
            keep veto at least 5
            return play(cue(veto, heads))
        }
    ";
    assert_eq!(compile(source).unwrap().certificate().cost, 1);
    let source = "plan p { hidden x: -1..1 return x == 0 or (x / x == 1) }";
    assert_eq!(compile(source).unwrap().certificate().cost, 0);
    fails("plan p { hidden x: 0..1 return x / x }", "division by zero");
    fails("plan p { return 9223372036854775807 + 1 }", "overflow");
}

#[test]
fn offer_calls_join_before_projection_and_let_shares_one_choice() {
    let narrowed = "
        fn identity(n: 1..1) = n
        plan choose { offer x: Bit when x == 1 }
        plan main { return identity(choose()) }
    ";
    assert_eq!(
        compile(narrowed)
            .unwrap()
            .session()
            .finish()
            .unwrap()
            .result,
        Value::Int(1)
    );
    let shared = "
        plan choose { offer v: Bit when true }
        plan main {
            let x = choose()
            offer y: Bit when y == x and x != x
        }
    ";
    fails(shared, "no acceptable result");
    let independent = shared.replace("x != x", "x != choose()");
    assert_eq!(compile(&independent).unwrap().certificate().cost, 0);
    let joint = "
        plan choose(s: Bool) { offer x: Bit when not s or x == 1 }
        plan main {
            hidden secret: Bool
            let x = choose(secret)
            offer result: Bit when x == result and (secret or x == 1)
        }
    ";
    let program = compile(joint).unwrap();
    assert_eq!(program.session().finish().unwrap().result, Value::Int(1));
}

#[test]
fn unresolved_choices_cannot_be_used_as_observations_or_promises() {
    for stmt in [
        "ask q = c",
        "invent i(c) -> Bit",
        "where c",
        "keep c at least 1",
        "shadow h as c",
    ] {
        let source = format!(
            "
            plan choose {{ offer x: Bool when true }}
            plan p {{ hidden h: Bool let c = choose() {stmt} return c }}
        "
        );
        fails(&source, "unresolved offer");
    }
}

#[test]
fn multiple_senders_are_chosen_jointly_and_only_see_their_inputs() {
    let source = "
        plan pair {
            hidden a: Bool
            hidden b: Bool
            invent x(a) -> Bit cost 2
            invent y(b) -> Bit
            return (a,b)
        }
    ";
    let (program, stats) = compile_with(source, None, &Limits::default()).unwrap();
    assert_eq!((stats.tables, stats.feasible_tables), (16, 4));
    assert_eq!(program.certificate().cost, 3);
    assert_eq!(program.certificate().senders.len(), 2);
    fails(&source.replace("y(b)", "y(a)"), "0 of 16");
}

#[test]
fn equivalent_reply_labels_count_as_distinct_sender_tables() {
    let source = "plan p { hidden x: Bit invent q(x) -> 1..3 return x }";
    let limits = Limits {
        max_states: 4,
        ..Limits::default()
    };
    let (program, stats) = compile_with(source, None, &limits).unwrap();
    assert_eq!((stats.tables, stats.feasible_tables), (9, 6));
    assert_eq!(program.certificate().cost, 1);

    let source = "plan p { hidden x: 1..20 invent q(x) -> Bit return 7 }";
    let limits = Limits {
        max_states: 1,
        ..Limits::default()
    };
    let (program, stats) = compile_with(source, None, &limits).unwrap();
    assert_eq!((stats.tables, stats.feasible_tables), (1 << 20, 1 << 20));
    assert_eq!(program.certificate().cost, 0);
}

#[test]
fn call_sites_have_fresh_coordinates_and_a_table_per_declaration() {
    let source = "
        plan tell {
            hidden x: Bool
            invent channel(x) -> Bit
            return x
        }
        plan main { return (tell(), tell()) }
    ";
    let (program, stats) = compile_with(source, None, &Limits::default()).unwrap();
    assert_eq!(
        (stats.worlds, stats.tables, stats.feasible_tables),
        (4, 4, 2)
    );
    assert_eq!(program.certificate().senders.len(), 1);
    assert_eq!(program.certificate().inputs.len(), 2);
    assert_eq!(program.certificate().cost, 2);
}

#[test]
fn shadow_requires_an_involution_preserving_the_initial_world_set() {
    fails(
        "plan p { hidden x: Bool shadow x as false return 1 }",
        "not an involution",
    );
    fails(
        "plan p { hidden x: Bool where x shadow x as not x return 1 }",
        "does not preserve",
    );
    fails(
        "plan p { hidden x: Bit shadow x as x + 1 return 1 }",
        "does not preserve",
    );
    let source = "
        plan p {
            hidden a: Bool hidden b: Bool
            ask q = a == b
            shadow a as not a
            offer v: Bool when v == (a == b)
        }
    ";
    fails(source, "shadow of a");
}

#[test]
fn lost_alternatives_and_failed_first_moves_are_explained() {
    let source = "
        plan p {
            hidden a: Bool hidden b: Bool
            ask left = a ask right = b
            keep (a,b) at least 2
            return a == b
        }
    ";
    let error = compile(source).unwrap_err().to_string();
    for text in [
        "left can reply",
        "right can reply",
        "Cannot keep (a,b) at least 2",
    ] {
        assert!(error.contains(text), "{error}");
    }
    fails(
        "plan p { hidden x: 1..6 keep x % 2 at least 3 return 0 }",
        "Only 2 distinct",
    );
    fails(
        "plan p { hidden x: Bool return x }",
        "No question separates",
    );
}

#[test]
fn bad_sources_have_specific_diagnostics() {
    for (source, why) in [
        ("", "expected at least one plan"),
        ("plan p { hidden x: 3..2 return 0 }", "nonempty"),
        ("plan p { ask x = 1 cost 0 return 0 }", "positive integer"),
        ("plan p { return if true then 1 else false }", "found Bool"),
        ("plan p { return 1 and 2 }", "expected Bool"),
        ("plan p { return missing }", "unknown value"),
        ("plan p { hidden s: Seat return s }", "unknown type"),
        (
            "plan p { let x = 0 let x = 1 return 0 }",
            "duplicate binding",
        ),
        (
            "plan p { ask x = 1 ask x = 2 return 0 }",
            "duplicate question",
        ),
        ("plan p { return p() }", "acyclic"),
        ("fn x() = y() fn y() = x() plan p { return x() }", "acyclic"),
        (
            "fn f() = other() plan other {return 1} plan p {return f()}",
            "pure function",
        ),
        (
            "plan p { hidden f: Bit -> Bool return f(2) }",
            "undefined at 2",
        ),
        ("fn f(x: Bit) = x plan p {return f(3)}", "outside"),
        ("plan p { offer x: Bit when x }", "expected Bool"),
        ("plan p { return 0", "end of input"),
        ("plan p { return € }", "unexpected character"),
    ] {
        fails(source, why);
    }
}

#[test]
fn both_conditional_branches_contribute_to_the_inferred_range() {
    fails(
        "fn f(n: 0..0) = n plan p { hidden x: Bool ask q = x return f(if x then 0 else 1) }",
        "outside 0..0",
    );
    fails(
        "fn f(r: { n: Bit }) = r.n plan p {
        hidden x: Bool hidden b: Bit return f(if x then { n: b } else { n: 2 })
    }",
        "outside",
    );
}

#[test]
fn expanded_calls_types_and_nested_tables_respect_limits() {
    let mut functions = String::from("fn f0(x) = x\n");
    for i in 1..=42 {
        functions.push_str(&format!(
            "fn f{i}(x) = {}f{}(x)\n",
            "not ".repeat(48),
            i - 1
        ));
    }
    functions.push_str("plan p { return f42(false) }");
    assert!(matches!(compile(&functions), Err(Error::Limit(_))));

    let mut aliases = String::from("type T0 = Bit\n");
    for i in 0..30 {
        aliases.push_str(&format!("type T{} = (T{i}, T{i})\n", i + 1));
    }
    aliases.push_str("plan p { hidden x: T30 return true }");
    assert!(matches!(compile(&aliases), Err(Error::Limit(_))));

    let nested = "plan p { hidden x: 1..4096 -> 1..4096 -> 0..0 return true }";
    assert!(matches!(compile(nested), Err(Error::Limit(_))));
}

#[test]
fn exhaustion_reports_unknown_instead_of_a_false_impossibility_proof() {
    let source = "plan p { hidden x: Bool invent q(x) -> Bit return x }";
    for limits in [
        Limits {
            max_worlds: 1,
            ..Limits::default()
        },
        Limits {
            max_tables: 3,
            ..Limits::default()
        },
        Limits {
            max_states: 1,
            ..Limits::default()
        },
        Limits {
            timeout: Some(Duration::ZERO),
            ..Limits::default()
        },
    ] {
        assert!(matches!(
            compile_with(source, None, &limits),
            Err(Error::Limit(_))
        ));
    }
    let huge = "plan p { hidden x: 1..1000 -> Bool return true }";
    assert!(matches!(compile(huge), Err(Error::Limit(_))));
}
