//! Parsing of CPU lists and of the plugin's variables: the happy paths, every
//! malformed shape, and the errors naming the variable at fault.
#![allow(missing_docs)]

use std::error::Error;

use ergo_cpus::{
    Assignments, ENV_ISOLATED, ENV_MILLICPUS, ENV_SHARED, EnvError, ListError, MAX_CPU, OutOfRange,
    parse_cpu_list,
};

#[test]
fn parses_singles_ranges_and_a_mix() -> Result<(), Box<dyn Error>> {
    // Arrange
    let cases: [(&str, Vec<usize>); 4] = [
        ("3", vec![3]),
        ("0-3", vec![0, 1, 2, 3]),
        ("0-3,8,10-11", vec![0, 1, 2, 3, 8, 10, 11]),
        ("1,5", vec![1, 5]),
    ];

    for (text, want) in cases {
        // Act
        let got = parse_cpu_list(text)?;

        // Assert
        assert_eq!(got, want, "{text}");
    }
    Ok(())
}

#[test]
fn keeps_the_written_order_and_ignores_surrounding_space() -> Result<(), Box<dyn Error>> {
    assert_eq!(parse_cpu_list(" 5 , 1-2 \n")?, vec![5, 1, 2]);
    Ok(())
}

#[test]
fn an_empty_list_is_an_empty_set() -> Result<(), Box<dyn Error>> {
    assert_eq!(parse_cpu_list("")?, Vec::<usize>::new());
    assert_eq!(parse_cpu_list("  \n")?, Vec::<usize>::new());
    Ok(())
}

#[test]
fn accepts_the_highest_cpu_and_rejects_the_next() -> Result<(), Box<dyn Error>> {
    assert_eq!(
        parse_cpu_list(&(MAX_CPU - 1).to_string())?,
        vec![MAX_CPU - 1]
    );
    assert_eq!(
        parse_cpu_list(&MAX_CPU.to_string()),
        Err(ListError::TooLarge { cpu: MAX_CPU })
    );
    Ok(())
}

#[test]
fn rejects_malformed_lists_with_a_typed_error() {
    let cases = [
        ("1,,2", ListError::EmptyItem),
        ("1,", ListError::EmptyItem),
        (",1", ListError::EmptyItem),
        ("-3", ListError::EmptyItem),
        ("3-", ListError::EmptyItem),
        ("a", ListError::NotANumber { item: "a".into() }),
        ("+3", ListError::NotANumber { item: "+3".into() }),
        ("1-2-3", ListError::NotANumber { item: "2-3".into() }),
        ("0x3", ListError::NotANumber { item: "0x3".into() }),
        ("3-1", ListError::Reversed { start: 3, end: 1 }),
        ("0-1024", ListError::TooLarge { cpu: 1024 }),
        (
            "99999999999999999999999",
            ListError::TooLarge { cpu: usize::MAX },
        ),
        (
            "99999999999999999999-1",
            ListError::TooLarge { cpu: usize::MAX },
        ),
        ("2000-1500", ListError::TooLarge { cpu: 2000 }),
        ("1,1", ListError::Duplicate { cpu: 1 }),
        ("0-3,2", ListError::Duplicate { cpu: 2 }),
    ];

    for (text, want) in cases {
        assert_eq!(parse_cpu_list(text), Err(want), "{text:?}");
    }
}

#[test]
fn reads_the_plugins_variables() -> Result<(), Box<dyn Error>> {
    // Arrange: the values the plugin writes for two exclusive CPUs and a
    // quarter core of helper time.
    let vars = Assignments::from_vars(Some("1,5"), Some("4"), Some("250"))?;

    // Assert
    assert_eq!(vars.isolated_cpus(), [1, 5]);
    assert_eq!(vars.shared(), [4]);
    assert_eq!(vars.millicpus(), Some(250));
    assert_eq!(vars.isolated(0)?, 1);
    assert_eq!(vars.isolated(1)?, 5);
    Ok(())
}

#[test]
fn millicpus_is_optional_and_checked() -> Result<(), Box<dyn Error>> {
    assert_eq!(
        Assignments::from_vars(Some("1"), Some("0"), None)?.millicpus(),
        None
    );
    for bad in ["", "abc", "-1", "+5", "1.5", "99999999999"] {
        assert_eq!(
            Assignments::from_vars(Some("1"), Some("0"), Some(bad)),
            Err(EnvError::InvalidMillicpus {
                var: ENV_MILLICPUS,
                value: bad.into()
            }),
            "{bad:?}"
        );
    }
    Ok(())
}

#[test]
fn a_missing_variable_is_named() {
    let no_isolated = Assignments::from_vars(None, Some("0"), None);
    let no_shared = Assignments::from_vars(Some("1"), None, None);

    assert_eq!(no_isolated, Err(EnvError::Missing { var: ENV_ISOLATED }));
    assert_eq!(no_shared, Err(EnvError::Missing { var: ENV_SHARED }));
    assert!(
        no_isolated
            .err()
            .is_some_and(|e| e.to_string().contains("ERGON_ISOLATED_CPUS"))
    );
    assert!(
        no_shared
            .err()
            .is_some_and(|e| e.to_string().contains("ERGON_SHARED_CPUS"))
    );
}

#[test]
fn an_invalid_list_names_its_variable_and_the_reason() {
    let got = Assignments::from_vars(Some("1,x"), Some("0"), None);
    assert_eq!(
        got,
        Err(EnvError::InvalidList {
            var: ENV_ISOLATED,
            reason: ListError::NotANumber { item: "x".into() }
        })
    );

    let shared = Assignments::from_vars(Some("1"), Some("3-1"), None);
    assert_eq!(
        shared,
        Err(EnvError::InvalidList {
            var: ENV_SHARED,
            reason: ListError::Reversed { start: 3, end: 1 }
        })
    );
    let text = shared.err().map(|e| e.to_string()).unwrap_or_default();
    assert!(text.contains("ERGON_SHARED_CPUS"), "{text}");
}

#[test]
fn a_set_but_empty_isolated_list_means_no_exclusive_cpus() -> Result<(), Box<dyn Error>> {
    // The plugin never writes an empty list (it sets the variable only for a
    // container with exclusive CPUs), so an empty value is parsed leniently.
    let vars = Assignments::from_vars(Some(""), Some("0"), None)?;

    assert_eq!(vars.isolated_cpus(), Vec::<usize>::new());
    assert_eq!(vars.isolated(0), Err(OutOfRange { index: 0, len: 0 }));
    Ok(())
}

#[test]
fn an_index_past_the_end_is_an_error_not_a_panic() -> Result<(), Box<dyn Error>> {
    let vars = Assignments::from_vars(Some("2,3"), Some("0"), None)?;

    assert_eq!(vars.isolated(2), Err(OutOfRange { index: 2, len: 2 }));
    assert_eq!(
        vars.isolated(usize::MAX),
        Err(OutOfRange {
            index: usize::MAX,
            len: 2
        })
    );
    Ok(())
}

#[test]
fn the_index_is_a_position_not_a_cpu_number() -> Result<(), Box<dyn Error>> {
    let vars = Assignments::from_vars(Some("2,3"), Some("0"), None)?;

    assert_eq!(vars.isolated(0)?, 2);
    Ok(())
}

#[test]
fn an_isolated_cpu_that_is_also_shared_is_refused() -> Result<(), Box<dyn Error>> {
    assert_eq!(
        Assignments::from_vars(Some("1,5"), Some("4,5"), None),
        Err(EnvError::Overlap { cpu: 5 })
    );
    let text = EnvError::Overlap { cpu: 5 }.to_string();
    assert!(text.contains('5') && text.contains("both"), "{text}");
    // Disjoint lists still parse.
    Assignments::from_vars(Some("1,5"), Some("4"), None)?;
    Ok(())
}

// `from_env` is `read_var` + `from_vars`, which the tests above cover; the
// `NotUnicode` path needs `set_var`, which is `unsafe`, so it is not tested.

#[test]
fn error_messages_say_what_is_wrong() {
    let too_large = ListError::TooLarge { cpu: 5000 }.to_string();
    let range = OutOfRange { index: 3, len: 2 }.to_string();
    let wrapped = Assignments::from_vars(Some("1"), Some("2,2"), None)
        .err()
        .map(|e| e.to_string())
        .unwrap_or_default();

    assert!(
        too_large.contains("5000") && too_large.contains("1024"),
        "{too_large}"
    );
    assert!(range.contains('3') && range.contains('2'), "{range}");
    assert!(
        wrapped.contains("ERGON_SHARED_CPUS") && wrapped.contains("listed twice"),
        "{wrapped}"
    );
}
