//! Vendor Charge Controller Implementations

pub mod acer;
pub mod asus;
pub mod dell;
pub mod hp;
pub mod huawei;
pub mod lenovo;
pub mod mock;
pub mod msi;
pub mod xiaomi;

pub use acer::AcerController;
pub use asus::AsusController;
pub use dell::DellController;
pub use hp::HpController;
pub use huawei::HuaweiController;
pub use lenovo::LenovoController;
pub use mock::MockController;
pub use msi::MsiController;
pub use xiaomi::XiaomiController;
