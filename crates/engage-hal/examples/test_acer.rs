use engage_hal::vendors::acer::AcerController;
use engage_hal::traits::ChargeController;

fn main() {
    println!("Testing Acer Battery Health Control WMI call...");
    let controller = AcerController::new("Nitro AN515-45");
    println!("Applying 80% charge limit (enabling Care Mode)...");
    match controller.apply_limit(80) {
        Ok(_) => println!("SUCCESS: Acer Care Mode applied via root\\wmi BatteryControl!"),
        Err(e) => eprintln!("FAILED: {e}"),
    }
}
