//! CLI: print the fidelity report for an FBX file.
//! Usage: cargo run --example fbx_report -- model.fbx
use std::process::ExitCode;

fn main() -> ExitCode {
    let Some(path) = std::env::args().nth(1) else {
        eprintln!("usage: fbx_report <file.fbx>");
        return ExitCode::FAILURE;
    };
    let data = match std::fs::read(&path) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("cannot read {path}: {e}");
            return ExitCode::FAILURE;
        }
    };
    match sevyn_fbx_import::import_fbx(&data) {
        Ok(scene) => {
            print!("{}", scene.report.to_text());
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("import failed: {e}");
            ExitCode::FAILURE
        }
    }
}
