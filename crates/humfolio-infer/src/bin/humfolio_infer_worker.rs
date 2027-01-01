#![forbid(unsafe_code)]

fn main() -> std::process::ExitCode {
    humfolio_infer::worker_ipc::run_worker()
}
