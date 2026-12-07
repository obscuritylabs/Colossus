//! Private Hosted code evaluator entry point for the Linux Control Plane deployment.

fn main() -> std::process::ExitCode {
    colossus_cloud_server::code_evaluator::run()
}
