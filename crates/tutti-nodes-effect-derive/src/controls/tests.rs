use quote::quote;

use super::*;

/// The message the derive refuses `input` with.
fn refusal(input: TokenStream) -> String {
    expand(input)
        .expect_err("the derive must refuse this")
        .to_string()
}

#[test]
fn a_law_without_a_range() {
    let input = quote!(
        struct C {
            #[control(Linear)]
            gain: Param<Db>,
        }
    );
    assert!(refusal(input).contains(NEEDS_RANGE));
}

#[test]
fn a_word_where_the_range_goes() {
    let input = quote!(
        struct C {
            #[control(Linear, glides)]
            gain: Param<Db>,
        }
    );
    assert_eq!(refusal(input), NEEDS_RANGE);
}

#[test]
fn a_control_that_does_not_say_how_a_change_arrives() {
    let input = quote!(
        struct C {
            #[control(Linear, LOW..=HIGH, per_frame)]
            gain: Param<Db>,
        }
    );
    assert!(refusal(input).contains(NEEDS_CHANGE));
}

#[test]
fn an_unknown_word() {
    let input = quote!(
        struct C {
            #[control(Linear, LOW..=HIGH, smooth)]
            gain: Param<Db>,
        }
    );
    assert_eq!(refusal(input), UNKNOWN_WORD);
}

#[test]
fn two_ways_for_a_change_to_arrive() {
    let input = quote!(
        struct C {
            #[control(Linear, LOW..=HIGH, glides, steps)]
            gain: Param<Db>,
        }
    );
    assert_eq!(refusal(input), ONE_CHANGE);
}

#[test]
fn a_law_in_the_attribute_of_controls() {
    let input = quote!(
        struct C {
            #[controls(Linear, LOW..=HIGH, glides)]
            gain: Param<Db>,
        }
    );
    assert_eq!(refusal(input), LAW_IS_CONTROL);
    assert!(LAW_IS_CONTROL.contains("`#[control(..)]`"));
}

#[test]
fn a_skip_in_the_attribute_of_one_control() {
    let input = quote!(
        struct C {
            #[control(skip)]
            gain: Param<Db>,
        }
    );
    assert_eq!(refusal(input), SKIP_IS_CONTROLS);
    assert!(SKIP_IS_CONTROLS.contains("`#[controls(skip)]`"));
}

#[test]
fn a_skipped_field_with_a_law() {
    let input = quote!(
        struct C {
            #[controls(skip)]
            #[control(Linear, LOW..=HIGH, glides)]
            gain: Param<Db>,
        }
    );
    assert_eq!(refusal(input), SKIPPED_HAS_NONE);
}

#[test]
fn a_law_on_a_field_that_is_no_parameter() {
    let input = quote!(
        struct C {
            #[control(Linear, LOW..=HIGH, glides)]
            band: Band,
        }
    );
    assert_eq!(refusal(input), NOT_A_NUMBER);
}

#[test]
fn a_skipped_field_is_nowhere_in_the_code() {
    let input = quote!(
        struct C {
            #[controls(skip)]
            secret: Param<Db>,
        }
    );
    let code = expand(input).expect("it derives").to_string();
    assert!(!code.contains("secret"), "{code}");
}

#[test]
fn a_type_that_is_not_a_struct_with_named_fields() {
    for input in [
        quote!(
            enum C {
                A,
            }
        ),
        quote!(
            struct C(Param<Db>);
        ),
    ] {
        assert_eq!(
            refusal(input),
            "`C` cannot derive EffectControls: only the named fields of a struct name controls"
        );
    }
}
