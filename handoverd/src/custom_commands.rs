//! Allowlisted desktop commands.
//!
//! The user defines fixed commands in
//! `$XDG_CONFIG_HOME/handover/custom-commands.toml` (or
//! `~/.config/handover/custom-commands.toml`). Only listed commands run, with
//! fixed arguments and no shell, interpolation, or caller-supplied input. A
//! missing or unreadable file means the feature is dormant, never an error
//! for other daemon paths.

use std::collections::BTreeMap;
use std::future::Future;
use std::path::PathBuf;
use std::time::Duration;

use handover_core::{CustomCommandEntry, CustomCommandFailure, CustomCommandResult};
use tokio::process::Command;

const RUN_TIMEOUT: Duration = Duration::from_secs(30);
/// Discard output and bound execution time. Only the exit status is reported.
async fn run_program(program: &str, args: &[String]) -> Result<std::process::ExitStatus, RunError> {
    let mut child = Command::new(program)
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|_| RunError::Spawn)?;
    tokio::time::timeout(RUN_TIMEOUT, child.wait())
        .await
        .map_err(|_| RunError::Timeout)?
        .map_err(|_| RunError::Spawn)
}

#[derive(Debug)]
enum RunError {
    Spawn,
    Timeout,
}

pub(crate) fn config_path() -> PathBuf {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")));
    base.map(|base| base.join("handover").join("custom-commands.toml"))
        .unwrap_or_else(|| PathBuf::from("/dev/null"))
}

/// Load and validate the allowlist. Unknown tables and keys are ignored so a
/// newer file never breaks an older daemon; invalid entries are skipped.
pub(crate) fn load() -> BTreeMap<String, Vec<String>> {
    let path = config_path();
    let text = std::fs::read_to_string(path).unwrap_or_default();
    parse(&text)
}

fn parse(text: &str) -> BTreeMap<String, Vec<String>> {
    handover_native::parse_custom_commands(text)
        .into_iter()
        .collect()
}

pub(crate) fn entries() -> Vec<CustomCommandEntry> {
    load()
        .into_iter()
        .map(|(name, argv)| CustomCommandEntry { name, argv })
        .collect()
}

/// Run one allowlisted command. No shell is involved and the caller supplies
/// nothing beyond the name; unknown names are rejected before any spawn.
pub(crate) async fn run(name: &str) -> CustomCommandResult {
    run_with(name, &load()).await
}

fn run_with(
    name: &str,
    commands: &BTreeMap<String, Vec<String>>,
) -> impl Future<Output = CustomCommandResult> {
    let result = commands.get(name).cloned();
    async move {
        let Some(argv) = result else {
            return CustomCommandResult {
                name: name.to_owned(),
                accepted: false,
                exit_code: None,
                failure: Some(CustomCommandFailure::UnknownCommand),
            };
        };
        let (program, args) = argv.split_first().expect("validated non-empty");
        match run_program(program, args).await {
            Err(RunError::Timeout) => CustomCommandResult {
                name: name.to_owned(),
                accepted: false,
                exit_code: None,
                failure: Some(CustomCommandFailure::TimedOut),
            },
            Err(RunError::Spawn) => CustomCommandResult {
                name: name.to_owned(),
                accepted: false,
                exit_code: None,
                failure: Some(CustomCommandFailure::SpawnFailed),
            },
            Ok(status) => CustomCommandResult {
                name: name.to_owned(),
                accepted: true,
                exit_code: status.code(),
                failure: None,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn valid_allowlist_parses_name_and_argv() {
        let commands = parse(
            "# stay-awake helpers\n[[command]]\nname = \"lock-screen\"\nargv = [\"loginctl\", \"lock-session\"]\n",
        );
        assert_eq!(
            commands.get("lock-screen"),
            Some(&vec!["loginctl".to_owned(), "lock-session".to_owned()])
        );
    }

    #[test]
    fn invalid_entries_are_skipped_without_breaking_valid_ones() {
        let commands = parse(
            "[[command]]\nname = \"Bad Name!\"\nargv = [\"x\"]\n\
             [[command]]\nname = \"good\"\nargv = \"not-a-list\"\n\
             [[command]]\nname = \"ok\"\nargv = [\"true\"]\n",
        );
        assert_eq!(commands.len(), 1);
        assert!(commands.contains_key("ok"));
    }

    #[tokio::test]
    async fn unknown_command_is_rejected_before_spawn() {
        let commands = BTreeMap::new();
        let result = run_with("no-such-command", &commands).await;
        assert!(!result.accepted);
        assert_eq!(result.failure, Some(CustomCommandFailure::UnknownCommand));
        assert_eq!(result.exit_code, None);
    }

    #[tokio::test]
    async fn allowlisted_program_runs_without_shell() {
        let commands = BTreeMap::from([("succeed".to_owned(), vec!["true".to_owned()])]);
        let result = run_with("succeed", &commands).await;
        assert!(result.accepted);
        assert_eq!(result.exit_code, Some(0));
        assert_eq!(result.failure, None);
    }

    #[tokio::test]
    async fn verbose_command_finishes_without_blocking_on_unused_output() {
        let commands = BTreeMap::from([(
            "verbose".to_owned(),
            vec![
                "sh".to_owned(),
                "-c".to_owned(),
                "head -c 2097152 /dev/zero && head -c 2097152 /dev/zero >&2".to_owned(),
            ],
        )]);
        let result = tokio::time::timeout(Duration::from_secs(5), run_with("verbose", &commands))
            .await
            .expect("unused command output must not block completion");
        assert!(result.accepted);
        assert_eq!(result.exit_code, Some(0));
        assert_eq!(result.failure, None);
    }

    #[tokio::test]
    async fn missing_program_reports_spawn_failure() {
        let commands = BTreeMap::from([(
            "missing".to_owned(),
            vec!["handover-no-such-binary".to_owned()],
        )]);
        let result = run_with("missing", &commands).await;
        assert!(!result.accepted);
        assert_eq!(result.failure, Some(CustomCommandFailure::SpawnFailed));
    }
}
