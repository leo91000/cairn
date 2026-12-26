//! Normalized usage from the existing coding-agent drivers.
pub use cairn_contracts::{
    AccountResets as Resets, AccountUsage as Usage, AccountWindow as Window,
};

pub fn duration_label(minutes: Option<i64>) -> String {
    match minutes {
        None | Some(0) => "Usage window".into(),
        Some(10080) => "Weekly".into(),
        Some(m) if m % 1440 == 0 => format!("{}-day window", m / 1440),
        Some(m) if m % 60 == 0 => format!("{}-hour window", m / 60),
        Some(m) => format!("{m}-minute window"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn read(value: &Value) -> Usage {
        Usage::parse(value).unwrap()
    }

    fn usage(general: f64, model: f64) -> Usage {
        read(&json!({
            "allowed": true,
            "windows": [
                { "id": "main:primary", "usedPercent": general, "models": [] },
                { "id": "main:secondary", "usedPercent": 10.0, "models": [] },
                { "id": "spark:primary", "usedPercent": model, "models": ["gpt-spark"] },
            ],
        }))
    }

    #[test]
    fn model_windows_only_limit_their_models() {
        assert_eq!(usage(20., 95.).remaining(""), Some(80.));
        assert_eq!(usage(20., 95.).remaining("gpt-spark"), Some(5.));
        assert_eq!(
            usage(20., 95.).limiting("gpt-spark").unwrap().id,
            "spark:primary"
        );
        assert_eq!(Usage::default().remaining(""), None);
        assert_eq!(usage(130., 0.).remaining(""), Some(0.));
    }

    #[test]
    fn blocked_and_recovered_consider_each_window() {
        let mut reached = usage(20., 40.);
        reached.windows[2].reached = true;
        assert!(reached.blocked("gpt-spark"));
        assert!(!reached.blocked(""));
        assert!(Usage::recovered(&reached, &usage(20., 40.), "gpt-spark"));
        assert!(!Usage::recovered(&reached, &usage(20., 40.), ""));
        assert!(!Usage::recovered(&reached, &usage(100., 40.), "gpt-spark"));
        assert!(read(&json!({ "allowed": false, "windows": [] })).blocked(""));
        assert!(Usage::recovered(&usage(100., 0.), &usage(40., 0.), ""));
        assert!(!Usage::recovered(&usage(40., 0.), &usage(40., 0.), ""));
        assert!(!Usage::recovered(&usage(100., 0.), &usage(100., 0.), ""));
        let before =
            read(&json!({ "allowed": false, "windows": [{ "id": "w", "usedPercent": 10.0 }] }));
        assert!(Usage::recovered(&before, &usage(10., 0.), ""));
    }

    #[test]
    fn paid_balance_does_not_turn_an_unrelated_window_reset_into_recovery() {
        let mut before = usage(100., 50.);
        before.use_balance = true;
        before.windows[0].reached = true;
        let mut after = before.clone();
        after.windows[2].used_percent = Some(0.into());
        assert_eq!(after.remaining("gpt-spark"), Some(0.));
        assert!(!Usage::recovered(&before, &after, "gpt-spark"));

        after.windows[0].used_percent = Some(20.into());
        after.windows[0].reached = false;
        assert!(Usage::recovered(&before, &after, "gpt-spark"));
    }

    #[test]
    fn empty_usage_keeps_its_shape() {
        assert_eq!(
            Usage::default().to_value(),
            json!({ "allowed": true, "windows": [], "resets": null })
        );
    }

    #[test]
    fn durations_have_readable_labels() {
        assert_eq!(duration_label(Some(300)), "5-hour window");
        assert_eq!(duration_label(Some(10080)), "Weekly");
        assert_eq!(duration_label(Some(2880)), "2-day window");
        assert_eq!(duration_label(Some(45)), "45-minute window");
        assert_eq!(duration_label(None), "Usage window");
    }
}
