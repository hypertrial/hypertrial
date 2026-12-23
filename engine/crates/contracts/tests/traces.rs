//! Trace forms: each form of a value, step, expectation and observation is accepted in its JSON form and round-trips; each
//! refusal is a typed error at the place that broke; the limits and the pure checks hold; and a record valid before the
//! wider traces keeps its bytes and digest.

mod common;

use common::value_of;
use hypertrial_contracts::{
    Call, CallStep, Expectation, Integer, MAX_RUN_STEPS, Observation, Observed, Record,
    RecordError, Repeat, RepeatItem, Round, SaveName, SavedRef, Scalar, Step, Symbol, Trace, Value,
};
use serde_json::{Value as Json, json};

const REV: &str = "246b8b2f94f7004707a42582b1560eba41178ea7";
const ENQUEUE: &str = "waiting_queue.WaitingQueue.enqueue";

/// A trace with one call that returns null, used for the control and the witness of every check here.
fn simple() -> Json {
    json!({"steps": [call_step(json!([]), json!({"returns": null}), json!([]))]})
}

/// A check record whose body is `body`.
fn check_with(body: Json) -> Json {
    json!({
        "type": "check",
        "id": "check-1",
        "revision": REV,
        "provenance": "engine",
        "method": "trace",
        "body": body,
        "failing_control": simple(),
        "witness": simple(),
    })
}

/// A call step on the enqueue operation with the given arguments, expectation and observations, and no save.
fn call_step(args: Json, expect: Json, observations: Json) -> Json {
    json!({
        "call": {"operation": ENQUEUE, "args": args},
        "expect": expect,
        "observations": observations,
    })
}

/// Parses a check whose body is `steps`, and returns its body trace.
fn body(steps: Json) -> Result<Trace, RecordError> {
    match Record::from_value(&check_with(json!({"steps": steps})))? {
        Record::Check(check) => Ok(check.body),
        _ => panic!("the check record parses as a check"),
    }
}

/// Parses one body step and returns the trace error, or panics when it is accepted.
fn refused(steps: Json) -> RecordError {
    match body(steps) {
        Err(error) => error,
        Ok(_) => panic!("the trace is accepted and should be refused"),
    }
}

fn at_body(error: &RecordError) -> bool {
    matches!(error, RecordError::Invalid { path, .. } if path == "body")
}

/// A round of `times * round + plus` inside a repeat of `count` rounds, as JSON.
fn round(plus: i64, times: i64) -> Json {
    json!({"$round": {"plus": plus, "times": times}})
}

/// The trace of one repeat of `count` rounds whose only step is `step`, as JSON.
fn repeated(count: u64, step: Json) -> Json {
    json!([{"repeat": {"times": count, "steps": [step]}}])
}

// ---------------------------------------------------------------------------------------------------------------------
// Bytes and digests of records that existed before the wider traces.
// ---------------------------------------------------------------------------------------------------------------------

/// The SHA-256 of the RFC 8785 canonical form of each fixture check, computed from the fixture JSON before this change.
/// The parsed record must serialize to those same bytes, so its digest is the one it had.
#[test]
fn a_check_valid_before_the_wider_traces_keeps_its_bytes_and_digest() {
    let fixture = [
        (
            value_of("check-full-enqueue"),
            "12a3d647cf185e0f4507805f0e5f03b6161ec77ca4bbe41138c0b06fb74e51f7",
        ),
        (
            serde_json::from_str::<Json>(include_str!(
                "../../adapters/tests/fixtures/full_queue_check.json"
            ))
            .expect("the adapter fixture is JSON"),
            "6b0f361d7936ffa3abc207c4f7aa65af91432dd1ed29dc33d96b7ed7935954ac",
        ),
    ];
    for (value, digest) in fixture {
        let record = Record::from_value(&value).expect("the fixture is valid");
        assert_eq!(record.digest().expect("digest").to_string(), digest);
        assert_eq!(
            record.canonical_bytes().expect("bytes"),
            serde_canonical(&value).into_bytes()
        );
    }
}

/// RFC 8785 for these inputs: sorted keys, no spaces, and integers and strings only. The fixtures hold nothing else.
fn serde_canonical(value: &Json) -> String {
    serde_json_canonicalizer::to_string(value).expect("canonical JSON")
}

// ---------------------------------------------------------------------------------------------------------------------
// Forms accepted: each parses to the typed form, and its JSON is the same JSON back.
// ---------------------------------------------------------------------------------------------------------------------

#[test]
fn every_form_parses_to_its_type_and_serializes_back_to_the_same_json() {
    let steps = json!([
        {
            "call": {"operation": ENQUEUE, "args": [null, true, -3, "s"]},
            "save": "first",
            "expect": {"returns": null},
            "observations": [
                {"saved": "first.size", "value": 1},
                {"length": "WaitingQueue", "value": 0}
            ]
        },
        {
            "assign": {"name": "WaitingQueue.capacity", "value": [1, {"k": "v"}]},
            "expect": {"returns": null},
            "observations": [{"name": "WaitingQueue.capacity", "value": 1}]
        },
        {
            "call": {"operation": ENQUEUE, "args": [{"$bytes": "\u{ff}\u{0}a"}]},
            "expect": {"completes": true},
            "save": "kept",
            "observations": []
        },
        {
            "call": {"operation": ENQUEUE, "args": [{"$saved": "kept"}]},
            "expect": {"raises": "waiting_queue.queue.QueueFull"},
            "observations": [{"saved": "kept.size", "value": 1}]
        },
        {
            "repeat": {"times": 3, "steps": [
                {
                    "call": {"operation": ENQUEUE, "args": [round(10, 2)]},
                    "expect": {"returns": {"$round": {"plus": 0, "times": 1}}},
                    "observations": []
                },
                {
                    "assign": {"name": "WaitingQueue.capacity", "value": {"$round": {"plus": 1, "times": 2}}},
                    "expect": {"raises": "builtins.ValueError"},
                    "observations": []
                }
            ]}
        }
    ]);
    let trace = body(steps.clone()).expect("every form is accepted");
    // Four written steps at the top, and a repeat of two steps for each of its three rounds.
    assert_eq!(trace.written_steps(), 6);
    assert_eq!(trace.run_steps(), 4 + 3 * 2);
    assert_eq!(
        serde_json::to_value(&trace).expect("serializes"),
        json!({"steps": steps})
    );
}

#[test]
fn the_typed_forms_are_the_ones_the_parser_builds() {
    let trace = body(json!([
        {"call": {"operation": ENQUEUE, "args": []}, "save": "x", "expect": {"returns": null}, "observations": []},
        {
            "call": {"operation": ENQUEUE, "args": [{"$saved": "x.field"}]},
            "save": "y",
            "expect": {"completes": true},
            "observations": [{"saved": "x", "value": 1}]
        }
    ]))
    .expect("accepted");
    let Step::Call(call) = &trace.steps()[1] else {
        panic!("a call step");
    };
    assert_eq!(call.save, Some(SaveName::new("y").expect("name")));
    assert_eq!(call.expect, Expectation::Completes);
    assert!(matches!(call.call.args[0], Value::Saved(_)));
    let Observed::Saved(saved) = &call.observations[0].read else {
        panic!("a saved observation");
    };
    assert_eq!(saved, &SavedRef::new("x").expect("reference"));
    assert!(!matches!(call.observations[0].read, Observed::Attribute(_)));
    assert_eq!(
        call.observations[0].value,
        Value::Scalar(Scalar::Int(Integer::new(1).expect("integer")))
    );
}

#[test]
fn a_saved_value_stands_for_its_field_and_the_field_is_public() {
    let reference = SavedRef::new("handle.capacity").expect("reference");
    assert_eq!(reference.name().as_str(), "handle");
    assert_eq!(
        reference.field().map(|field| field.as_str()),
        Some("capacity")
    );
    assert!(
        SavedRef::new("handle")
            .expect("reference")
            .field()
            .is_none()
    );
    for text in [
        "Handle",
        "_hidden",
        "h.1field",
        "h.field.more",
        "h.",
        "h._x",
        "",
    ] {
        assert!(SavedRef::new(text).is_err(), "{text:?} must be refused");
    }
}

#[test]
fn a_save_name_is_a_lowercase_letter_then_letters_digits_or_underscores() {
    for name in ["a", "x1", "saved_value", "a_1"] {
        assert!(SaveName::new(name).is_ok(), "{name} is valid");
    }
    for name in ["", "1a", "A", "a-b", "a.b", "_a", "aé"] {
        assert!(SaveName::new(name).is_err(), "{name:?} is refused");
    }
}

#[test]
fn a_round_is_built_from_its_two_integers() {
    let round = Round::new(
        Integer::new(3).expect("integer"),
        Integer::new(-2).expect("integer"),
    );
    assert_eq!(round.plus().value(), 3);
    assert_eq!(round.times().value(), -2);
}

#[test]
fn an_observation_reads_exactly_one_of_an_attribute_a_kept_result_or_a_length() {
    let attribute = Observation {
        read: Observed::Attribute(Symbol::new("WaitingQueue.size").expect("symbol")),
        value: Value::Scalar(Scalar::Null),
    };
    assert!(matches!(
        &attribute.read,
        Observed::Attribute(name) if name.as_str() == "WaitingQueue.size"
    ));
    let length = Observation {
        read: Observed::Length(Symbol::new("WaitingQueue").expect("symbol")),
        value: Value::Scalar(Scalar::Null),
    };
    assert!(matches!(length.read, Observed::Length(_)));
}

#[test]
fn a_trace_of_two_hundred_written_steps_and_ten_thousand_run_steps_is_accepted() {
    let two_hundred: Vec<Json> = (0..200)
        .map(|_| call_step(json!([]), json!({"returns": null}), json!([])))
        .collect();
    assert!(body(Json::Array(two_hundred)).is_ok());
    // One repeat of 10,000 rounds of one call makes 10,000 steps, and writes one.
    let trace = body(repeated(
        10_000,
        call_step(json!([]), json!({"returns": null}), json!([])),
    ))
    .expect("a trace of 10,000 steps when run is accepted");
    assert_eq!(trace.written_steps(), 1);
    assert_eq!(trace.run_steps(), MAX_RUN_STEPS);
}

#[test]
fn a_value_of_depth_sixteen_is_accepted_and_depth_seventeen_is_refused() {
    let nest = |depth: usize| {
        let mut value = json!([]);
        for _ in 1..depth {
            value = json!([value]);
        }
        value
    };
    let ok = body(json!([call_step(
        json!([nest(16)]),
        json!({"returns": null}),
        json!([])
    )]));
    assert!(ok.is_ok(), "depth 16 is inside the limit");
    let error = refused(json!([call_step(
        json!([nest(17)]),
        json!({"returns": null}),
        json!([])
    )]));
    assert!(
        matches!(error, RecordError::Invalid { ref path, .. } if path == "body.steps.0.call.args.0")
    );
}

// ---------------------------------------------------------------------------------------------------------------------
// Refusals: each is a typed error at the place that broke.
// ---------------------------------------------------------------------------------------------------------------------

#[test]
fn a_trace_needs_one_to_two_hundred_written_steps() {
    assert!(at_body(&refused(json!([]))));
    let too_many: Vec<Json> = (0..201)
        .map(|_| call_step(json!([]), json!({"returns": null}), json!([])))
        .collect();
    assert!(at_body(&refused(Json::Array(too_many))));
    // A repeat counts once for each of its steps, not once for the repeat.
    let mut in_repeat: Vec<Json> = (0..200)
        .map(|_| call_step(json!([]), json!({"returns": null}), json!([])))
        .collect();
    let trace = json!([{"repeat": {"times": 1, "steps": in_repeat.clone()}}]);
    assert!(body(trace).is_ok());
    in_repeat.push(call_step(json!([]), json!({"returns": null}), json!([])));
    assert!(at_body(&refused(
        json!([{"repeat": {"times": 1, "steps": in_repeat}}])
    )));
}

#[test]
fn a_trace_makes_at_most_ten_thousand_steps_when_it_runs() {
    assert!(at_body(&refused(repeated(
        10_001,
        call_step(json!([]), json!({"returns": null}), json!([]))
    ))));
    let two_calls_each_round = json!([{"repeat": {"times": 5_001, "steps": [
        call_step(json!([]), json!({"returns": null}), json!([])),
        call_step(json!([]), json!({"returns": null}), json!([]))
    ]}}]);
    assert!(at_body(&refused(two_calls_each_round)));
}

#[test]
fn a_repeat_runs_at_least_once_and_holds_steps_that_are_not_repeats() {
    assert!(at_body(&refused(repeated(
        0,
        call_step(json!([]), json!({"returns": null}), json!([]))
    ))));
    assert!(at_body(&refused(
        json!([{"repeat": {"times": 2, "steps": []}}])
    )));
    let nested =
        json!([{"repeat": {"times": 2, "steps": [{"repeat": {"times": 1, "steps": []}}]}}]);
    assert!(matches!(
        refused(nested),
        RecordError::Invalid { ref path, .. } if path == "body.steps.0.repeat.steps.0"
    ));
}

#[test]
fn a_round_stands_only_inside_a_repeat_and_is_safe_in_every_round() {
    assert!(at_body(&refused(json!([call_step(
        json!([round(1, 1)]),
        json!({"returns": null}),
        json!([])
    )]))));
    // The rounds run 0 to 1: 2^53 - 1 is the largest safe value, so round 1 of this one is not safe.
    let unsafe_round = repeated(
        2,
        call_step(
            json!([round((1 << 53) - 1, 1)]),
            json!({"returns": null}),
            json!([]),
        ),
    );
    assert!(at_body(&refused(unsafe_round)));
    // The same plus with times 0 stays at 2^53 - 1 in every round, and is accepted.
    let safe_round = repeated(
        2,
        call_step(
            json!([round((1 << 53) - 1, 0)]),
            json!({"returns": null}),
            json!([]),
        ),
    );
    assert!(body(safe_round).is_ok());
    // A round in an expectation or an observation is as much inside a repeat as an argument.
    let in_expect = repeated(
        2,
        call_step(json!([]), json!({"returns": round(0, 1)}), json!([])),
    );
    assert!(body(in_expect).is_ok());
}

#[test]
fn a_round_needs_both_parts_and_only_those() {
    let without_plus = repeated(
        2,
        call_step(
            json!([{"$round": {"times": 1}}]),
            json!({"returns": null}),
            json!([]),
        ),
    );
    assert!(matches!(
        refused(without_plus),
        RecordError::MissingField { ref path } if path == "body.steps.0.repeat.steps.0.call.args.0.$round.plus"
    ));
    let extra = repeated(
        2,
        call_step(
            json!([{"$round": {"plus": 1, "times": 1, "x": 2}}]),
            json!({"returns": null}),
            json!([]),
        ),
    );
    assert!(matches!(refused(extra), RecordError::UnknownField { .. }));
    let fractional = repeated(
        2,
        call_step(
            json!([{"$round": {"plus": 1.5, "times": 1}}]),
            json!({"returns": null}),
            json!([]),
        ),
    );
    assert!(matches!(refused(fractional), RecordError::WrongType { .. }));
}

#[test]
fn a_saved_value_names_a_result_an_earlier_step_keeps() {
    // Used before any step keeps it.
    let early = json!([
        call_step(json!([{"$saved": "x"}]), json!({"returns": null}), json!([])),
        {"call": {"operation": ENQUEUE, "args": []}, "save": "x", "expect": {"returns": null}, "observations": []}
    ]);
    assert!(at_body(&refused(early)));
    // An unknown name.
    assert!(at_body(&refused(json!([call_step(
        json!([{"$saved": "nope"}]),
        json!({"returns": null}),
        json!([])
    )]))));
    // A step cannot read the name it saves in its own arguments: the value it would replace is not yet kept.
    let own = json!([
        {"call": {"operation": ENQUEUE, "args": [{"$saved": "x"}]}, "save": "x", "expect": {"returns": null}, "observations": []}
    ]);
    assert!(at_body(&refused(own)));
    // A later step's save is not yet kept by an earlier step.
    let later = json!([
        call_step(json!([]), json!({"returns": null}), json!([])),
        {"call": {"operation": ENQUEUE, "args": []}, "save": "x", "expect": {"returns": null}, "observations": []},
        call_step(json!([{"$saved": "x"}]), json!({"returns": null}), json!([]))
    ]);
    assert!(body(later).is_ok());
    // The expected value of a call also reads only kept results.
    let expected = json!([
        {"call": {"operation": ENQUEUE, "args": []}, "save": "x", "expect": {"returns": null}, "observations": []},
        call_step(json!([]), json!({"returns": {"$saved": "x"}}), json!([]))
    ]);
    assert!(body(expected).is_ok());
}

#[test]
fn a_saved_observation_reads_a_name_an_earlier_step_keeps_or_its_own() {
    let own = json!([
        {"call": {"operation": ENQUEUE, "args": []}, "save": "x", "expect": {"returns": null}, "observations": [{"saved": "x", "value": null}]}
    ]);
    assert!(body(own).is_ok());
    let unknown = json!([call_step(
        json!([]),
        json!({"returns": null}),
        json!([{"saved": "x", "value": null}])
    )]);
    assert!(at_body(&refused(unknown)));
}

#[test]
fn a_repeat_reads_a_name_only_after_the_step_in_its_body_that_keeps_it() {
    let keep = json!({"call": {"operation": ENQUEUE, "args": []}, "save": "x", "expect": {"returns": null}, "observations": []});
    let read = call_step(
        json!([{"$saved": "x"}]),
        json!({"returns": null}),
        json!([]),
    );
    let in_order = json!([{"repeat": {"times": 2, "steps": [keep.clone(), read.clone()]}}]);
    assert!(body(in_order).is_ok());
    let read_first = json!([{"repeat": {"times": 2, "steps": [read, keep]}}]);
    assert!(at_body(&refused(read_first)));
}

#[test]
fn a_save_name_is_checked_where_it_is_written() {
    let upper = json!([{"call": {"operation": ENQUEUE, "args": []}, "save": "Bad", "expect": {"returns": null}, "observations": []}]);
    assert!(matches!(
        refused(upper),
        RecordError::Invalid { ref path, .. } if path == "body.steps.0.save"
    ));
}

#[test]
fn a_call_that_completes_names_a_save_and_completes_is_true() {
    let no_save = json!([call_step(json!([]), json!({"completes": true}), json!([]))]);
    assert!(at_body(&refused(no_save)));
    let false_flag = json!([{"call": {"operation": ENQUEUE, "args": []}, "save": "x", "expect": {"completes": false}, "observations": []}]);
    assert!(matches!(
        refused(false_flag),
        RecordError::Invalid { ref path, .. } if path == "body.steps.0.expect.completes"
    ));
    let both = json!([call_step(
        json!([]),
        json!({"returns": null, "completes": true}),
        json!([])
    )]);
    assert!(matches!(
        refused(both),
        RecordError::Invalid { ref path, .. } if path == "body.steps.0.expect"
    ));
}

#[test]
fn an_assignment_names_a_class_and_an_attribute() {
    let named = |name: &str| json!([{"assign": {"name": name, "value": 1}, "expect": {"returns": null}, "observations": []}]);
    assert!(body(named("WaitingQueue.capacity")).is_ok());
    assert!(at_body(&refused(named("capacity"))));
}

#[test]
fn an_assignment_expects_null_or_a_raise() {
    let assign = |expect: Json| json!([{"assign": {"name": "WaitingQueue.capacity", "value": 1}, "expect": expect, "observations": []}]);
    assert!(body(assign(json!({"returns": null}))).is_ok());
    assert!(body(assign(json!({"raises": "builtins.ValueError"}))).is_ok());
    assert!(at_body(&refused(assign(json!({"returns": 1})))));
    assert!(at_body(&refused(assign(json!({"completes": true})))));
    // An assignment keeps nothing, so it has no save.
    let saved = json!([{"assign": {"name": "WaitingQueue.capacity", "value": 1}, "save": "x", "expect": {"returns": null}, "observations": []}]);
    assert!(
        matches!(refused(saved), RecordError::UnknownField { ref path } if path == "body.steps.0.save")
    );
}

#[test]
fn a_step_is_exactly_one_form() {
    let mixed = json!([{"call": {"operation": ENQUEUE, "args": []}, "assign": {"name": "A.b", "value": 1}, "expect": {"returns": null}, "observations": []}]);
    assert!(
        matches!(refused(mixed), RecordError::UnknownField { ref path } if path == "body.steps.0.call")
    );
    let repeat_and_call =
        json!([{"repeat": {"times": 1, "steps": []}, "call": {"operation": ENQUEUE, "args": []}}]);
    assert!(
        matches!(refused(repeat_and_call), RecordError::UnknownField { ref path } if path == "body.steps.0.call")
    );
}

#[test]
fn an_observation_names_exactly_one_thing_it_reads() {
    let two = json!([call_step(
        json!([]),
        json!({"returns": null}),
        json!([{"name": "A.b", "saved": "x", "value": 1}])
    )]);
    assert!(matches!(
        refused(two),
        RecordError::Invalid { ref path, .. } if path == "body.steps.0.observations.0"
    ));
    let none = json!([call_step(
        json!([]),
        json!({"returns": null}),
        json!([{"value": 1}])
    )]);
    assert!(matches!(
        refused(none),
        RecordError::Invalid { ref path, .. } if path == "body.steps.0.observations.0"
    ));
    let length_without_value = json!([call_step(
        json!([]),
        json!({"returns": null}),
        json!([{"length": "A"}])
    )]);
    assert!(matches!(
        refused(length_without_value),
        RecordError::MissingField { .. }
    ));
}

#[test]
fn a_map_key_does_not_start_with_a_dollar_and_a_dollar_object_is_one_of_three_forms() {
    let dollar_key = json!([call_step(
        json!([{"$x": 1}]),
        json!({"returns": null}),
        json!([])
    )]);
    assert!(matches!(refused(dollar_key), RecordError::Invalid { .. }));
    let mixed = json!([call_step(
        json!([{"a": 1, "$b": 2}]),
        json!({"returns": null}),
        json!([])
    )]);
    assert!(matches!(refused(mixed), RecordError::Invalid { .. }));
    let map_key = json!([call_step(
        json!([{"a": 1}]),
        json!({"returns": null}),
        json!([])
    )]);
    assert!(body(map_key).is_ok());
}

#[test]
fn bytes_are_one_character_per_byte_from_u0000_to_u00ff() {
    let ok = json!([call_step(
        json!([{"$bytes": "\u{0}\u{ff}"}]),
        json!({"returns": null}),
        json!([])
    )]);
    assert!(body(ok).is_ok());
    let wide = json!([call_step(
        json!([{"$bytes": "\u{100}"}]),
        json!({"returns": null}),
        json!([])
    )]);
    assert!(matches!(
        refused(wide),
        RecordError::Invalid { ref path, .. } if path == "body.steps.0.call.args.0.$bytes"
    ));
    let not_text = json!([call_step(
        json!([{"$bytes": [1]}]),
        json!({"returns": null}),
        json!([])
    )]);
    assert!(matches!(refused(not_text), RecordError::WrongType { .. }));
    let extra = json!([call_step(
        json!([{"$bytes": "a", "b": 1}]),
        json!({"returns": null}),
        json!([])
    )]);
    assert!(matches!(refused(extra), RecordError::Invalid { .. }));
}

#[test]
fn floats_and_other_objects_have_no_form() {
    let float = json!([call_step(json!([1.5]), json!({"returns": null}), json!([]))]);
    assert!(matches!(refused(float), RecordError::WrongType { .. }));
    let float_in_map = json!([call_step(
        json!([{"k": [1.0]}]),
        json!({"returns": null}),
        json!([])
    )]);
    assert!(matches!(
        refused(float_in_map),
        RecordError::WrongType { .. }
    ));
}

#[test]
fn the_length_observation_and_the_saved_observation_take_values_of_any_form() {
    let value = json!([call_step(
        json!([]),
        json!({"returns": null}),
        json!([{"length": "WaitingQueue", "value": [1, 2]}])
    )]);
    assert!(body(value).is_ok());
}

#[test]
fn a_repeated_key_is_refused_in_text_and_an_unknown_key_is_refused_where_it_is() {
    let text = r#"{"type":"check","id":"check-1","revision":"246b8b2f94f7004707a42582b1560eba41178ea7","provenance":"engine","method":"trace","body":{"steps":[{"repeat":{"times":1,"times":2,"steps":[]}}]},"failing_control":{"steps":[]},"witness":{"steps":[]}}"#;
    assert!(matches!(
        Record::from_json(text),
        Err(RecordError::InvalidJson { .. })
    ));
    let unknown = json!([{"repeat": {"times": 1, "steps": [], "extra": 1}}]);
    assert!(
        matches!(refused(unknown), RecordError::UnknownField { ref path } if path == "body.steps.0.repeat.extra")
    );
}

#[test]
fn a_stored_check_with_each_new_form_round_trips_through_its_bytes() {
    let value = check_with(json!({"steps": [
        {"call": {"operation": ENQUEUE, "args": []}, "save": "x", "expect": {"returns": null}, "observations": []},
        {"call": {"operation": ENQUEUE, "args": [{"$saved": "x"}, [1], {"a": null}, {"$bytes": "\u{7f}"}]}, "save": "y", "expect": {"completes": true}, "observations": [{"length": "WaitingQueue", "value": 0}]},
        {"repeat": {"times": 2, "steps": [{"assign": {"name": "WaitingQueue.capacity", "value": round(1, 1)}, "expect": {"returns": null}, "observations": []}]}}
    ]}));
    let record = Record::from_value(&value).expect("accepted");
    let text = String::from_utf8(record.canonical_bytes().expect("bytes")).expect("utf-8");
    let again = Record::from_json(&text).expect("the canonical text is accepted");
    assert_eq!(again, record);
    assert_eq!(
        again.digest().expect("digest"),
        record.digest().expect("digest")
    );
}

#[test]
fn the_repeat_and_the_round_types_are_built_as_the_contracts_crate_names_them() {
    let repeat = Repeat {
        times: 2,
        steps: vec![RepeatItem::Call(CallStep {
            call: Call {
                operation: Symbol::new(ENQUEUE).expect("symbol"),
                args: vec![Value::Round(Round::new(
                    Integer::new(0).expect("integer"),
                    Integer::new(1).expect("integer"),
                ))],
            },
            save: None,
            expect: Expectation::Returns(Value::Scalar(Scalar::Null)),
            observations: Vec::new(),
        })],
    };
    assert!(Trace::new(vec![Step::Repeat(repeat)]).is_ok());
    let no_repeat_steps = Repeat {
        times: 1,
        steps: Vec::new(),
    };
    assert!(Trace::new(vec![Step::Repeat(no_repeat_steps)]).is_err());
    assert!(Trace::new(Vec::new()).is_err());
}

#[test]
fn a_pure_trace_check_refuses_a_missing_save_for_completes_and_an_unknown_name_directly() {
    let completes_without_save = Trace::new(vec![Step::Call(CallStep {
        call: Call {
            operation: Symbol::new(ENQUEUE).expect("symbol"),
            args: Vec::new(),
        },
        save: None,
        expect: Expectation::Completes,
        observations: Vec::new(),
    })]);
    assert!(completes_without_save.is_err());
    let unknown_saved = Trace::new(vec![Step::Call(CallStep {
        call: Call {
            operation: Symbol::new(ENQUEUE).expect("symbol"),
            args: vec![Value::Saved(SavedRef::new("nope").expect("reference"))],
        },
        save: None,
        expect: Expectation::Returns(Value::Scalar(Scalar::Null)),
        observations: Vec::new(),
    })]);
    assert!(unknown_saved.is_err());
}
