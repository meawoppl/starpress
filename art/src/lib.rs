//! Designs, how they divide into shots, and the lines that fill them.

pub mod design;
pub mod hatch;
pub mod plan;
pub mod studio;

pub use design::{Design, Item};

#[cfg(test)]
mod tests;
