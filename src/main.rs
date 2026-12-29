use clap::Parser;

fn main() {
    #[cfg(target_os = "linux")]
    if std::env::var_os("DISABLE_MANGOHUD").is_none() {
        // SAFETY: Single-threaded process startup before CLI parsing, threads, or Vulkan init.
        unsafe {
            std::env::set_var("DISABLE_MANGOHUD", "1");
        }
    }

    let cli = mg_render::cli::Cli::parse();
    let code = mg_render::run_cli(cli);
    if code != 0 {
        std::process::exit(code);
    }
}
