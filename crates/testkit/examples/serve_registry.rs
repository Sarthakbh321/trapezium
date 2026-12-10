//! Serve the fixture registry until killed, for debugging installs by hand:
//!
//! ```sh
//! cargo run -p trapezium-testkit --example serve_registry
//! npm install --registry <npm url> fixture-pad
//! pip install --index-url <pypi url> fixture-greet
//! ```

use trapezium_testkit::registry::FixtureRegistry;

fn main() -> std::io::Result<()> {
    let registry = FixtureRegistry::start()?;
    println!("npm:  {}", registry.npm_url());
    println!("pypi: {}", registry.pypi_url());
    loop {
        std::thread::park();
    }
}
