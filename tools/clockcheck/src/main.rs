//! (For one run on Windows: src/clock.rs against chrono.)
#![allow(dead_code)]
#[path = "../../../src/clock.rs"]
mod clock;
#[cfg(test)]
mod clock_vs_chrono;
fn main() {}
