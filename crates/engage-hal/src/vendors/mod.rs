//! Vendor Charge Controller Implementations

pub mod acer;
pub mod asus;
pub mod lenovo;
pub mod mock;
pub mod msi;

pub use acer::AcerController;
pub use asus::AsusController;
pub use lenovo::LenovoController;
pub use mock::MockController;
pub use msi::MsiController;
