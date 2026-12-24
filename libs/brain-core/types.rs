use serde::{Deserialize, Serialize};
use std::fmt;
use std::str::FromStr;

// --- Newtype IDs ---

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskId(pub i64);

impl FromStr for TaskId {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let n: i64 = s
            .parse()
            .map_err(|_| format!("invalid task id '{s}', expected positive integer"))?;
        if n <= 0 {
            return Err(format!("invalid task id '{n}', must be positive"));
        }
        Ok(TaskId(n))
    }
}

impl fmt::Display for TaskId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectId(pub i64);

impl FromStr for ProjectId {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let n: i64 = s
            .parse()
            .map_err(|_| format!("invalid project id '{s}', expected positive integer"))?;
        if n <= 0 {
            return Err(format!("invalid project id '{n}', must be positive"));
        }
        Ok(ProjectId(n))
    }
}

impl fmt::Display for ProjectId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

// --- Newtype Strings ---

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Agent(pub String);

impl FromStr for Agent {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let trimmed = s.trim();
        if trimmed.is_empty() {
            return Err("agent name cannot be empty".to_string());
        }
        Ok(Agent(trimmed.to_string()))
    }
}

impl fmt::Display for Agent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

// --- Enums ---

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskStatus {
    Open,
    InProgress,
    Done,
    Blocked,
    // Abandoned or superseded work. Terminal but distinct from Done, so it is
    // not counted as completed: `task_update` stamps `completed_at` only for
    // `TaskStatus::Done`.
    Cancelled,
    // Captured but not started, a state before Open. Not terminal, and must not
    // stamp `completed_at`.
    Backlog,
}

impl FromStr for TaskStatus {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "open" => Ok(TaskStatus::Open),
            "in_progress" => Ok(TaskStatus::InProgress),
            "done" => Ok(TaskStatus::Done),
            "blocked" => Ok(TaskStatus::Blocked),
            "cancelled" => Ok(TaskStatus::Cancelled),
            "backlog" => Ok(TaskStatus::Backlog),
            _ => Err(format!(
                "invalid status '{s}', expected one of: open, in_progress, done, blocked, cancelled, backlog"
            )),
        }
    }
}

impl fmt::Display for TaskStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TaskStatus::Open => write!(f, "open"),
            TaskStatus::InProgress => write!(f, "in_progress"),
            TaskStatus::Done => write!(f, "done"),
            TaskStatus::Blocked => write!(f, "blocked"),
            TaskStatus::Cancelled => write!(f, "cancelled"),
            TaskStatus::Backlog => write!(f, "backlog"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Priority {
    Low,
    Medium,
    High,
    Urgent,
}

impl FromStr for Priority {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "low" => Ok(Priority::Low),
            "medium" => Ok(Priority::Medium),
            "high" => Ok(Priority::High),
            "urgent" => Ok(Priority::Urgent),
            _ => Err(format!(
                "invalid priority '{s}', expected one of: low, medium, high, urgent"
            )),
        }
    }
}

impl fmt::Display for Priority {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Priority::Low => write!(f, "low"),
            Priority::Medium => write!(f, "medium"),
            Priority::High => write!(f, "high"),
            Priority::Urgent => write!(f, "urgent"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProjectStatus {
    Active,
    Paused,
    Completed,
    Archived,
}

impl FromStr for ProjectStatus {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "active" => Ok(ProjectStatus::Active),
            "paused" => Ok(ProjectStatus::Paused),
            "completed" => Ok(ProjectStatus::Completed),
            "archived" => Ok(ProjectStatus::Archived),
            _ => Err(format!(
                "invalid project status '{s}', expected one of: active, paused, completed, archived"
            )),
        }
    }
}

impl fmt::Display for ProjectStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ProjectStatus::Active => write!(f, "active"),
            ProjectStatus::Paused => write!(f, "paused"),
            ProjectStatus::Completed => write!(f, "completed"),
            ProjectStatus::Archived => write!(f, "archived"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn task_id_parses_positive_integer() {
        assert_eq!("42".parse::<TaskId>().unwrap(), TaskId(42));
    }

    #[test]
    fn task_id_rejects_zero() {
        assert!("0".parse::<TaskId>().is_err());
    }

    #[test]
    fn task_id_rejects_negative() {
        assert!("-1".parse::<TaskId>().is_err());
    }

    #[test]
    fn task_id_rejects_non_numeric() {
        assert!("abc".parse::<TaskId>().is_err());
    }

    #[test]
    fn project_id_parses_positive_integer() {
        assert_eq!("1".parse::<ProjectId>().unwrap(), ProjectId(1));
    }

    #[test]
    fn project_id_rejects_zero() {
        assert!("0".parse::<ProjectId>().is_err());
    }

    #[test]
    fn agent_parses_non_empty_string() {
        assert_eq!("Rune".parse::<Agent>().unwrap(), Agent("Rune".to_string()));
    }

    #[test]
    fn agent_rejects_empty_string() {
        assert!("".parse::<Agent>().is_err());
    }

    #[test]
    fn agent_trims_whitespace() {
        assert_eq!(
            "  Rune  ".parse::<Agent>().unwrap(),
            Agent("Rune".to_string())
        );
    }

    #[test]
    fn agent_rejects_whitespace_only() {
        assert!("   ".parse::<Agent>().is_err());
    }

    #[test]
    fn task_status_parses_snake_case() {
        assert_eq!("open".parse::<TaskStatus>().unwrap(), TaskStatus::Open);
        assert_eq!(
            "in_progress".parse::<TaskStatus>().unwrap(),
            TaskStatus::InProgress
        );
        assert_eq!("done".parse::<TaskStatus>().unwrap(), TaskStatus::Done);
        assert_eq!(
            "blocked".parse::<TaskStatus>().unwrap(),
            TaskStatus::Blocked
        );
    }

    #[test]
    fn task_status_parses_cancelled() {
        // A stored 'cancelled' row must round-trip through the type.
        assert_eq!(
            "cancelled".parse::<TaskStatus>().unwrap(),
            TaskStatus::Cancelled
        );
    }

    #[test]
    fn task_status_cancelled_round_trips() {
        let v = TaskStatus::Cancelled;
        let s = v.to_string();
        assert_eq!(s, "cancelled");
        let parsed: TaskStatus = s.parse().unwrap();
        assert_eq!(parsed, TaskStatus::Cancelled);
    }

    #[test]
    fn task_status_parses_backlog() {
        // A stored 'backlog' row must round-trip through the type.
        assert_eq!(
            "backlog".parse::<TaskStatus>().unwrap(),
            TaskStatus::Backlog
        );
    }

    #[test]
    fn task_status_backlog_round_trips() {
        let v = TaskStatus::Backlog;
        let s = v.to_string();
        assert_eq!(s, "backlog");
        let parsed: TaskStatus = s.parse().unwrap();
        assert_eq!(parsed, TaskStatus::Backlog);
    }

    #[test]
    fn task_status_rejects_unknown() {
        assert!("pending".parse::<TaskStatus>().is_err());
    }

    #[test]
    fn priority_parses_lowercase() {
        assert_eq!("low".parse::<Priority>().unwrap(), Priority::Low);
        assert_eq!("medium".parse::<Priority>().unwrap(), Priority::Medium);
        assert_eq!("high".parse::<Priority>().unwrap(), Priority::High);
        assert_eq!("urgent".parse::<Priority>().unwrap(), Priority::Urgent);
    }

    #[test]
    fn task_status_serializes_to_snake_case() {
        assert_eq!(
            serde_json::to_string(&TaskStatus::InProgress).unwrap(),
            "\"in_progress\""
        );
    }
}
