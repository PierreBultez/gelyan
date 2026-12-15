//! Product CSV import from a Magento 2.4.x product export (`docs/specs/product-csv-import.md`).
//!
//! Magento column names live only in [`magento`] (the format adapter) and in the test
//! fixtures; the rest of the engine works on Gelyan concepts.

pub mod context;
pub mod csv_stream;
pub mod existing;
pub mod files;
pub mod images;
pub mod links;
pub mod magento;
pub mod model;
pub mod plan;
pub mod report;
pub mod resolve;
pub mod runner;
pub mod scan;
pub mod service;
pub mod write;
pub mod zip_images;

pub use model::*;
