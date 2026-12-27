use engage_hal::wmi_utils::WmiConnection;

fn main() {
    let conn = WmiConnection::connect_root_wmi().expect("connect root\\WMI");
    let (charge_mw, discharge_mw, voltage_mv) = conn
        .query_battery_status()
        .expect("query BatteryStatus");
    println!("charge={charge_mw:?} mW discharge={discharge_mw:?} mW voltage={voltage_mv} mV");
}
