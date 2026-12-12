//! The rule for the name of an app, shared by "Add app" and "Rename".

/// The longest name the store takes (`senvakara_storage`, `MAX_APP_NAME_LEN`).
const LONGEST: usize = 80;

/// The name as it is stored: without the spaces around it.
pub(super) fn tidy(name: &str) -> String {
    name.trim().to_string()
}

/// Why `name` cannot be the name of an app, or `None` when it can. `others` are the names of
/// the apps it must differ from (every app but the one being renamed): the list on the left
/// tells apps apart by name alone, so two may not share one, whatever their case.
pub(super) fn name_problem(name: &str, others: &[String]) -> Option<String> {
    let name = name.trim();
    if name.is_empty() {
        return Some("Give the app a name, such as the product or site it runs.".into());
    }
    if name.chars().any(char::is_control) {
        return Some("Use a name of one line, without tabs or other control characters.".into());
    }
    let length = name.chars().count();
    if length > LONGEST {
        return Some(format!(
            "Shorten the name to {LONGEST} characters or fewer; it has {length}."
        ));
    }
    let lowered = name.to_lowercase();
    others
        .iter()
        .find(|other| other.trim().to_lowercase() == lowered)
        .map(|other| format!("Another app is already called {other}. Pick a different name."))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn others() -> Vec<String> {
        vec!["Shop".into(), "Blog".into()]
    }

    #[test]
    fn a_plain_new_name_is_fine() {
        assert_eq!(name_problem("API", &others()), None);
        assert_eq!(name_problem("  Field service  ", &others()), None);
        assert_eq!(tidy("  Field service  "), "Field service");
    }

    #[test]
    fn an_empty_name_asks_for_one() {
        for name in ["", "   ", "\t"] {
            let problem = name_problem(name, &[]).expect("a problem");
            assert!(problem.starts_with("Give the app a name"), "{problem}");
        }
    }

    #[test]
    fn a_name_another_app_has_is_refused_whatever_its_case() {
        let problem = name_problem(" shop ", &others()).expect("a problem");
        assert_eq!(
            problem,
            "Another app is already called Shop. Pick a different name."
        );
    }

    #[test]
    fn renaming_an_app_to_its_own_name_is_fine_when_it_is_left_out_of_the_others() {
        assert_eq!(name_problem("Shop", &["Blog".to_string()]), None);
    }

    #[test]
    fn a_name_longer_than_the_store_takes_says_how_long_it_may_be() {
        let exact = "a".repeat(80);
        assert_eq!(name_problem(&exact, &[]), None);
        let problem = name_problem(&"a".repeat(81), &[]).expect("a problem");
        assert!(problem.contains("80 characters") && problem.contains("81"));
    }

    #[test]
    fn control_characters_inside_a_name_are_refused() {
        assert!(name_problem("Shop\nBlog", &[]).is_some());
        assert!(name_problem("Shop\u{7}", &[]).is_some());
    }
}
