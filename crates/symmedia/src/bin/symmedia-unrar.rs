//! Extracts one RAR or 7z archive for the server in its own process (#51, D94); see `symmedia::unrar`.

fn main() -> std::process::ExitCode {
    symmedia::unrar::helper_main()
}
