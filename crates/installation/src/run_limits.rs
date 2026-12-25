use serde_json::Value;

/// The outcome shown for a run stopped by its time limit.
pub(crate) const EXCEEDED_MESSAGE: &str = "Run exceeded its time limit.";

/// No budget is represented by null in persisted checkpoints and execution plans.
/// Zero remaining milliseconds still means an exhausted, finite budget.
pub(crate) fn budget_ms(agent: &Value) -> Option<i64> {
    agent["timeoutMinutes"]
        .as_i64()
        .filter(|minutes| *minutes > 0)
        .map(|minutes| minutes * 60000)
}
