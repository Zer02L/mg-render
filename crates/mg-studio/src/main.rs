//! `mg-studio` — hybrid live-preview player (`winit + wgpu`) & embedded web editor (`--serve`).

mod audio;
mod backend;
mod native;
mod sandbox;
mod server;
mod session;
mod watcher;

use anyhow::Result;
use clap::Parser;
use session::Args;

fn main() -> Result<()> {
    #[cfg(target_os = "linux")]
    if std::env::var_os("DISABLE_MANGOHUD").is_none() {
        // SAFETY: single-threaded startup before windowing/Vulkan init.
        unsafe {
            std::env::set_var("DISABLE_MANGOHUD", "1");
        }
    }
    let args = Args::parse();
    if args.serve {
        server::run_server(args)
    } else {
        native::run_native(args)
    }
}
