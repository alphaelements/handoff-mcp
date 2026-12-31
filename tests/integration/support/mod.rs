//! Helpers shared by several integration-test modules. Each file is declared
//! exactly once here and imported with `use crate::support::<name>`.

pub mod binary;
pub mod call_examples;
pub mod chart_timeout;
pub mod images;
pub mod isolated;
pub mod onboarding_e2e;
pub mod paths;
pub mod perf_fixture;
pub mod wait;
