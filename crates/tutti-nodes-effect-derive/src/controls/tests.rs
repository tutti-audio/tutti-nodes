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
            #[control(Linear, per_frame)]
            gain: Param<Db>,
        }
    );
    assert_eq!(refusal(input), NEEDS_RANGE);
}

#[test]
fn an_unknown_word() {
    for word in [quote!(smooth), quote!(steps), quote!(per_frame, per_frame)] {
        let input = quote!(
            struct C {
                #[control(Linear, LOW..=HIGH, #word)]
                gain: Param<Db>,
            }
        );
        assert_eq!(refusal(input), UNKNOWN_WORD_AFTER_RANGE);
    }
}

#[test]
fn an_unknown_law() {
    let input = quote!(
        struct C {
            #[control(Semitones, LOW..=HIGH)]
            gain: Param<Db>,
        }
    );
    assert_eq!(refusal(input), UNKNOWN_LAW);
}

/// The range checked at compile time, if the derive writes one for `range`.
fn is_checked(range: TokenStream) -> bool {
    let input = quote!(
        struct C {
            #[control(Linear, #range)]
            gain: Param<Db>,
        }
    );
    let written = expand(input).expect("a control").to_string();
    written.contains(RANGE_IS_REVERSED)
}

#[test]
fn a_range_of_constants_is_checked_and_another_is_left_to_prepare() {
    for range in [
        quote!(Db::new(-60.0)..=Db::new(12.0)),
        quote!(Db::FLOOR..=MAX_THRESHOLD),
        quote!(Controls::MIN..=Controls::MAX),
        quote!(Hz::ZERO..=Hz::new(f64::MAX)),
    ] {
        assert!(is_checked(range.clone()), "{range}");
    }
    for range in [
        quote!(Hz::ZERO..=Hz::new(rate.get())),
        quote!(Self::MIN..=Self::MAX),
        quote!(-LIMIT..=LIMIT),
        quote!(floor..=ceiling),
        quote!(cutoff_range(rate)),
        quote!(Db::new(-MAX.get())..=MAX),
    ] {
        assert!(!is_checked(range.clone()), "{range}");
    }
}

#[test]
fn a_law_in_the_attribute_of_controls() {
    let input = quote!(
        struct C {
            #[controls(Linear, LOW..=HIGH)]
            gain: Param<Db>,
        }
    );
    assert_eq!(refusal(input), LAW_BELONGS_IN_CONTROL);
    assert!(LAW_BELONGS_IN_CONTROL.contains("`#[control(..)]`"));
}

#[test]
fn a_skip_in_the_attribute_of_one_control() {
    let input = quote!(
        struct C {
            #[control(skip)]
            gain: Param<Db>,
        }
    );
    assert_eq!(refusal(input), SKIP_BELONGS_IN_CONTROLS);
    assert!(SKIP_BELONGS_IN_CONTROLS.contains("`#[controls(skip)]`"));
}

#[test]
fn a_skipped_field_with_a_law() {
    let input = quote!(
        struct C {
            #[controls(skip)]
            #[control(Linear, LOW..=HIGH)]
            gain: Param<Db>,
        }
    );
    assert_eq!(refusal(input), SKIPPED_FIELD_HAS_CONTROL);
}

#[test]
fn a_law_on_a_field_that_is_no_parameter() {
    let input = quote!(
        struct C {
            #[control(Linear, LOW..=HIGH)]
            band: Band,
        }
    );
    assert_eq!(refusal(input), CONTROL_ON_NON_NUMBER);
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

#[test]
fn a_parameter_of_a_bare_float() {
    let fields = [
        quote!(gain: Param<f32>),
        quote!(
            #[control(Linear, LOW..=HIGH)]
            gain: Param<f64>
        ),
        quote!(gains: Vec<Param<f32>>),
        quote!(gain: Option<Param<f64>>),
    ];
    for field in fields {
        let input = quote!(
            struct C {
                #field,
            }
        );
        assert_eq!(refusal(input), BARE_FLOAT_CONTROL);
    }
}
