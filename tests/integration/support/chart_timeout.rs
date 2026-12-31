//! A report asks the VS Code extension for its chart images and waits for them
//! (30 s per chart by default). No test run has the extension, so the whole
//! integration-test process gets a short wait. The request is still written and
//! polled and still times out, unlike with `0`, which skips it.
//!
//! The limits of [`super::wait::PATIENT_ENV`] are set here as well.
//!
//! The variables are set before `main`, while the process has one thread, so no
//! test can read the environment while it is written. A value given by the
//! caller, or set by a test for itself, stays.

use handoff_mcp::charts::file_channel::CHART_TIMEOUT_ENV;

use super::wait::PATIENT_ENV;

/// Milliseconds a test waits for a chart.
const TEST_CHART_TIMEOUT_MS: &str = "200";

extern "C" fn set_time_limits() {
    for (name, value) in PATIENT_ENV {
        if std::env::var_os(name).is_none() {
            std::env::set_var(name, value);
        }
    }
    if std::env::var_os(CHART_TIMEOUT_ENV).is_none() {
        std::env::set_var(CHART_TIMEOUT_ENV, TEST_CHART_TIMEOUT_MS);
    }
}

/// Has the loader call [`set_time_limits`] before `main`.
#[used]
#[cfg_attr(
    any(target_os = "linux", target_os = "freebsd"),
    link_section = ".init_array"
)]
#[cfg_attr(target_vendor = "apple", link_section = "__DATA,__mod_init_func")]
#[cfg_attr(windows, link_section = ".CRT$XCU")]
static BEFORE_MAIN: extern "C" fn() = set_time_limits;

/// Each case runs this test binary again, so that neither the caller's
/// environment nor a test that chose a value for itself decides the outcome.
mod tests {
    use std::process::Command;

    use handoff_mcp::charts::file_channel::{
        per_chart_timeout, CHART_TIMEOUT_ENV, DEFAULT_PER_CHART_TIMEOUT,
    };

    use super::TEST_CHART_TIMEOUT_MS;

    /// Set for the child process, which then says what its wait is.
    const PROBE_ENV: &str = "HANDOFF_TEST_PROBE_CHART_TIMEOUT";
    const PROBE_PREFIX: &str = "chart wait in milliseconds: ";

    #[test]
    fn probe() {
        if std::env::var_os(PROBE_ENV).is_some() {
            println!("{PROBE_PREFIX}{}", per_chart_timeout().as_millis());
        }
    }

    /// The wait of a test process started with `given` in the variable.
    fn wait_of_a_run(given: Option<&str>) -> u128 {
        let exe = std::env::current_exe().expect("the test binary");
        let mut command = Command::new(exe);
        command
            .args(["support::chart_timeout::tests::probe", "--exact"])
            .arg("--nocapture")
            .env(PROBE_ENV, "1")
            .env_remove(CHART_TIMEOUT_ENV);
        if let Some(value) = given {
            command.env(CHART_TIMEOUT_ENV, value);
        }
        let output = command.output().expect("run the test binary");
        let stdout = String::from_utf8_lossy(&output.stdout);
        stdout
            .split_once(PROBE_PREFIX)
            .and_then(|(_, rest)| rest.split_whitespace().next())
            .and_then(|value| value.parse().ok())
            .unwrap_or_else(|| panic!("the probe did not answer: {stdout}"))
    }

    #[test]
    fn a_test_run_waits_a_short_time_for_charts_without_being_told() {
        let wait = wait_of_a_run(None);
        assert_eq!(wait.to_string(), TEST_CHART_TIMEOUT_MS);
        assert!(wait > 0 && wait < DEFAULT_PER_CHART_TIMEOUT.as_millis());
    }

    #[test]
    fn a_wait_given_by_the_caller_stays() {
        assert_eq!(wait_of_a_run(Some("1234")), 1234);
    }
}
