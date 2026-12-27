//! An instrument in small: it plays a recorded sound, and you give it another while notes ring.
//!
//! The node brings its own background work, which lets the new sound in and drops the old one once
//! its last note has ended. The program only calls `set`.
//!
//! ```text
//! cargo run -p tutti-nodes-control --example instrument
//! ```

// A graph does not build under `--cfg loom`, so there is nothing to run there.
#[cfg(not(loom))]
mod app;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    #[cfg(not(loom))]
    app::run()?;
    Ok(())
}
