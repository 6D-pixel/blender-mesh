use std::process::ExitCode;

fn main() -> ExitCode {
    match blender_mesh::run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("blender-mesh: {error:#}");
            ExitCode::FAILURE
        }
    }
}
