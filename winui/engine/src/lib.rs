// The classic project model uses only pulse_ui::bytes. Supply that formatter
// locally so the original merge, backup and guard code need no UI dependency.
extern crate self as pulse_ui;

pub fn bytes(size: u64) -> String {
    match size {
        0..1024 => format!("{size} B"),
        1024..1_048_576 => format!("{:.1} KiB", size as f64 / 1024.),
        1_048_576..1_073_741_824 => format!("{:.1} MiB", size as f64 / 1_048_576.),
        _ => format!("{:.2} GiB", size as f64 / 1_073_741_824.),
    }
}

#[path = r"..\..\..\src"]
mod classic {
    pub mod guard;
    pub mod project;
}
pub use classic::{guard, project};
pub mod copy;
pub mod recovery;
pub mod text;
pub mod work;
