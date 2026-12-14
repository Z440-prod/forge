//! Which Claude model and effort a prompt gets, decided without a model call. Only the aliases
//! Claude Code documents for plan-included models are chosen; `fable` and `[1m]` variants can
//! bill usage credits and are only ever used when the operator names them and allows that.

use autorouter_runtime::routing::{Demand, Level};

pub const MODELS: [&str; 3] = ["haiku", "sonnet", "opus"];
pub const EFFORTS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];

#[derive(Clone, Debug, PartialEq)]
pub struct Choice {
    pub model: String,
    pub effort: String,
    pub reason: String,
}

pub fn billed(model: &str) -> bool {
    let model = model.to_lowercase();
    model.contains("fable") || model.contains("[1m]") || model == "best"
}

fn rank(model: &str) -> usize {
    MODELS
        .iter()
        .position(|m| model.contains(m))
        .unwrap_or(MODELS.len())
}

pub fn choose(prompt: &str, failures: u8) -> Choice {
    let level = Demand::assess(prompt, "", failures).level;
    let (model, effort, what) = match level {
        Level::Routine => ("haiku", "low", "routine"),
        Level::Standard => ("sonnet", "medium", "standard"),
        Level::Difficult => ("opus", "medium", "difficult"),
        Level::Extreme => ("opus", "high", "very difficult"),
    };
    let repaired = if failures > 0 {
        " after a failed check"
    } else {
        ""
    };
    Choice {
        model: model.into(),
        effort: effort.into(),
        reason: format!("{what} work{repaired}"),
    }
}

/// What an operator-chosen profile runs on.
pub fn for_profile(profile: crate::profile::Profile) -> Choice {
    use crate::profile::Profile;
    let (model, effort) = match profile {
        Profile::Quick => ("haiku", "low"),
        Profile::Standard => ("sonnet", "medium"),
        Profile::Deep => ("opus", "high"),
    };
    Choice {
        model: model.into(),
        effort: effort.into(),
        reason: "chosen profile".into(),
    }
}

/// Within a conversation the model only moves up: moving down would discard the prompt cache to
/// save little.
pub fn follow_up(current: &Choice, prompt: &str, failures: u8) -> Choice {
    let next = choose(prompt, failures);
    let next = if failures >= 2 && rank(&current.model) < 2 {
        Choice {
            model: "opus".into(),
            effort: "high".into(),
            reason: "two failed checks".into(),
        }
    } else {
        next
    };
    if rank(&next.model) > rank(&current.model) {
        next
    } else {
        current.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn routine_work_stays_small_and_failures_escalate_once() {
        let small = choose("List the files", 0);
        assert_eq!(small.model, "haiku");
        assert_eq!(
            choose("Design the crash recovery architecture", 0).model,
            "opus"
        );
        let up = follow_up(&small, "Fix the deadlock in the scheduler", 0);
        assert_eq!(up.model, "opus");
        assert_eq!(follow_up(&up, "List the files", 0), up);
        assert_eq!(follow_up(&small, "continue", 2).model, "opus");
        assert!(billed("fable") && billed("opus[1m]") && !billed("opus"));
    }
}
