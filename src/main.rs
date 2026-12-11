use std::process::ExitCode;

fn main() -> ExitCode {
    match mesh_render::run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("mesh-render: {error:#}");
            ExitCode::FAILURE
        }
    }
}
