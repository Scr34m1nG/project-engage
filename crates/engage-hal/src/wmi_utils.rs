//! Safe WMI execution utility for root\WMI ACPI classes

use windows::core::{BSTR, PCWSTR, VARIANT};
use windows::Win32::Foundation::S_OK;
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoSetProxyBlanket, CoUninitialize, CLSCTX_INPROC_SERVER,
    COINIT_MULTITHREADED, RPC_C_AUTHN_LEVEL_DEFAULT, RPC_C_IMP_LEVEL_IMPERSONATE,
    EOAC_NONE,
};
use windows::Win32::System::Ole::SafeArrayCreateVector;
use windows::Win32::System::Variant::{VT_ARRAY, VT_UI1};
use windows::Win32::System::Wmi::{
    IWbemClassObject, IWbemLocator, IWbemServices, WbemLocator,
    WBEM_FLAG_FORWARD_ONLY, WBEM_FLAG_RETURN_IMMEDIATELY, WBEM_GENERIC_FLAG_TYPE,
};

pub struct WmiConnection {
    /// `None` only after `Drop` released the proxy; every method runs before that.
    services: Option<IWbemServices>,
    /// True only when this connection's `CoInitializeEx` returned `S_OK`.
    owns_com: bool,
}

impl WmiConnection {
    /// Connect to root\WMI namespace (the ACPI classes).
    pub fn connect_root_wmi() -> Result<Self, String> {
        Self::connect_namespace(r"ROOT\WMI")
    }

    /// Connect to an arbitrary WMI namespace (e.g. ROOT\CIMV2 for the
    /// standard OS classes).
    pub fn connect_namespace(namespace: &str) -> Result<Self, String> {
        // S_OK means we own a COM reference; S_FALSE means the thread was already
        // initialized and only the caller owns it; an error means no reference.
        let owns_com = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) == S_OK };

        match connect_services(namespace) {
            Ok(services) => Ok(Self {
                services: Some(services),
                owns_com,
            }),
            Err(e) => {
                if owns_com {
                    unsafe { CoUninitialize() };
                }
                Err(e)
            }
        }
    }

    pub fn services(&self) -> &IWbemServices {
        self.services
            .as_ref()
            .expect("WmiConnection services released")
    }

    fn svc(&self) -> Result<&IWbemServices, String> {
        self.services
            .as_ref()
            .ok_or_else(|| "WMI connection closed".to_string())
    }

    /// Read ACPI battery telemetry: (charge_mw, discharge_mw, voltage_mv)
    pub fn query_battery_status(&self) -> Result<(u32, u32, u32), String> {
        unsafe {
            let flags = WBEM_GENERIC_FLAG_TYPE(
                WBEM_FLAG_FORWARD_ONLY.0 | WBEM_FLAG_RETURN_IMMEDIATELY.0,
            );
            let enumerator = self
                .svc()?
                .ExecQuery(
                    &BSTR::from("WQL"),
                    &BSTR::from("SELECT ChargeRate, DischargeRate, Voltage FROM BatteryStatus"),
                    flags,
                    None,
                )
                .map_err(|e| format!("ExecQuery(BatteryStatus) failed: {e}"))?;

            let mut objects = [None::<IWbemClassObject>];
            let mut returned = 0u32;
            enumerator
                .Next(2000, &mut objects, &mut returned)
                .ok()
                .map_err(|e| format!("BatteryStatus enumeration failed: {e}"))?;

            let object = objects[0]
                .as_ref()
                .ok_or_else(|| "BatteryStatus instance not found".to_string())?;

            // Missing properties read as 0: some batteries do not report rates.
            let read = |name: &str| -> u32 {
                let mut value = VARIANT::default();
                let ok = object.Get(&BSTR::from(name), 0, &mut value, None, None);
                match ok {
                    Ok(()) => u32::try_from(&value).unwrap_or(0),
                    Err(_) => 0,
                }
            };

            Ok((read("ChargeRate"), read("DischargeRate"), read("Voltage")))
        }
    }

    /// First instance of a class, for one-shot property reads.
    fn query_first_instance(&self, class_name: &str) -> Result<IWbemClassObject, String> {
        unsafe {
            let flags = WBEM_GENERIC_FLAG_TYPE(
                WBEM_FLAG_FORWARD_ONLY.0 | WBEM_FLAG_RETURN_IMMEDIATELY.0,
            );
            let query = format!("SELECT * FROM {class_name}");
            let enumerator = self
                .svc()?
                .ExecQuery(
                    &BSTR::from("WQL"),
                    &BSTR::from(query),
                    flags,
                    None,
                )
                .map_err(|e| format!("ExecQuery({class_name}) failed: {e}"))?;

            let mut objects = [None::<IWbemClassObject>];
            let mut returned = 0u32;
            enumerator
                .Next(2000, &mut objects, &mut returned)
                .ok()
                .map_err(|e| format!("{class_name} enumeration failed: {e}"))?;

            objects[0]
                .take()
                .ok_or_else(|| format!("{class_name} instance not found"))
        }
    }

    /// Whether a class exists and is queryable in the connected namespace:
    /// the WQL query itself must succeed. A valid-but-empty class is still
    /// queryable (zero instances is a legitimate result); a missing class
    /// fails at `ExecQuery` or at the first `Next`. Read-only — used by the
    /// FR-7 experimental vendor probes.
    pub fn query_class_exists(&self, class_name: &str) -> Result<(), String> {
        unsafe {
            let flags = WBEM_GENERIC_FLAG_TYPE(
                WBEM_FLAG_FORWARD_ONLY.0 | WBEM_FLAG_RETURN_IMMEDIATELY.0,
            );
            let query = format!("SELECT * FROM {class_name}");
            let enumerator = self
                .svc()?
                .ExecQuery(
                    &BSTR::from("WQL"),
                    &BSTR::from(query),
                    flags,
                    None,
                )
                .map_err(|e| format!("ExecQuery({class_name}) failed: {e}"))?;

            let mut objects = [None::<IWbemClassObject>];
            let mut returned = 0u32;
            enumerator
                .Next(2000, &mut objects, &mut returned)
                .ok()
                .map_err(|e| format!("{class_name} enumeration failed: {e}"))?;
            Ok(())
        }
    }

    /// Reads one u32 property. A missing property, a null/empty variant, or
    /// a failed read is `None` — never 0 (a real 0 reads as `Some(0)`).
    fn read_opt_u32(object: &IWbemClassObject, name: &str) -> Option<u32> {
        unsafe {
            let mut value = VARIANT::default();
            object
                .Get(&BSTR::from(name), 0, &mut value, None, None)
                .ok()?;
            u32::try_from(&value).ok()
        }
    }

    /// Reads one string property; missing or null is `None`.
    fn read_opt_string(object: &IWbemClassObject, name: &str) -> Option<String> {
        unsafe {
            let mut value = VARIANT::default();
            object
                .Get(&BSTR::from(name), 0, &mut value, None, None)
                .ok()?;
            BSTR::try_from(&value).ok().map(|b| b.to_string())
        }
    }

    fn query_opt_u32(&self, class_name: &str, property: &str) -> Option<u32> {
        self.query_first_instance(class_name)
            .ok()
            .and_then(|object| Self::read_opt_u32(&object, property))
    }

    /// Standard ACPI battery health:
    /// (BatteryStaticData.DesignedCapacity,
    ///  BatteryFullChargedCapacity.FullChargedCapacity,
    ///  BatteryCycleCount.CycleCount).
    /// A missing class, instance, or property is `None` for that field —
    /// never an error that kills the caller, and never a fabricated 0.
    pub fn query_battery_health(&self) -> (Option<u32>, Option<u32>, Option<u32>) {
        (
            self.query_opt_u32("BatteryStaticData", "DesignedCapacity"),
            self.query_opt_u32("BatteryFullChargedCapacity", "FullChargedCapacity"),
            self.query_opt_u32("BatteryCycleCount", "CycleCount"),
        )
    }

    /// Execute a 2-argument u32 method (common in ASUS ATK: DEVS(dev_id, ctrl_param))
    pub fn execute_method_2_u32(
        &self,
        class_name: &str,
        method_name: &str,
        arg1: (&str, u32),
        arg2: (&str, u32),
    ) -> Result<u32, String> {
        unsafe {
            let class_bstr = BSTR::from(class_name);
            let method_bstr = BSTR::from(method_name);

            let mut class_obj: Option<IWbemClassObject> = None;
            self.svc()?
                .GetObject(&class_bstr, Default::default(), None, Some(&mut class_obj), None)
                .map_err(|e| format!("GetObject({class_name}) failed: {e}"))?;

            let class_obj = class_obj.ok_or_else(|| "ClassObject is null".to_string())?;

            let mut in_params_def: Option<IWbemClassObject> = None;
            class_obj
                .GetMethod(&method_bstr, 0, &mut in_params_def, std::ptr::null_mut())
                .map_err(|e| format!("GetMethod({method_name}) failed: {e}"))?;

            let in_params_def = in_params_def.ok_or_else(|| "InParams definition is null".to_string())?;
            let in_instance = in_params_def
                .SpawnInstance(0)
                .map_err(|e| format!("SpawnInstance failed: {e}"))?;

            let var1 = VARIANT::from(arg1.1);
            in_instance
                .Put(&BSTR::from(arg1.0), 0, &var1, 0)
                .map_err(|e| format!("Put({}) failed: {e}", arg1.0))?;

            let var2 = VARIANT::from(arg2.1);
            in_instance
                .Put(&BSTR::from(arg2.0), 0, &var2, 0)
                .map_err(|e| format!("Put({}) failed: {e}", arg2.0))?;

            let mut out_params: Option<IWbemClassObject> = None;
            self.svc()?
                .ExecMethod(
                    &class_bstr,
                    &method_bstr,
                    Default::default(),
                    None,
                    &in_instance,
                    Some(&mut out_params),
                    None,
                )
                .map_err(|e| format!("ExecMethod({method_name}) failed: {e}"))?;

            Ok(0)
        }
    }

    /// Execute a 1-argument u32 method (e.g. SetChargeThreshold)
    pub fn execute_method_1_u32(
        &self,
        class_name: &str,
        method_name: &str,
        arg: (&str, u32),
    ) -> Result<u32, String> {
        unsafe {
            let class_bstr = BSTR::from(class_name);
            let method_bstr = BSTR::from(method_name);

            let mut class_obj: Option<IWbemClassObject> = None;
            self.svc()?
                .GetObject(&class_bstr, Default::default(), None, Some(&mut class_obj), None)
                .map_err(|e| format!("GetObject({class_name}) failed: {e}"))?;

            let class_obj = class_obj.ok_or_else(|| "ClassObject is null".to_string())?;

            let mut in_params_def: Option<IWbemClassObject> = None;
            class_obj
                .GetMethod(&method_bstr, 0, &mut in_params_def, std::ptr::null_mut())
                .map_err(|e| format!("GetMethod({method_name}) failed: {e}"))?;

            let in_params_def = in_params_def.ok_or_else(|| "InParams definition is null".to_string())?;
            let in_instance = in_params_def
                .SpawnInstance(0)
                .map_err(|e| format!("SpawnInstance failed: {e}"))?;

            let var = VARIANT::from(arg.1);
            in_instance
                .Put(&BSTR::from(arg.0), 0, &var, 0)
                .map_err(|e| format!("Put({}) failed: {e}", arg.0))?;

            let mut out_params: Option<IWbemClassObject> = None;
            self.svc()?
                .ExecMethod(
                    &class_bstr,
                    &method_bstr,
                    Default::default(),
                    None,
                    &in_instance,
                    Some(&mut out_params),
                    None,
                )
                .map_err(|e| format!("ExecMethod({method_name}) failed: {e}"))?;

            Ok(0)
        }
    }

    /// Resolve the WMI object path of the first instance of a class
    /// (instance methods must be executed on the instance, not the class name).
    fn first_instance_path(&self, class_name: &str) -> Result<BSTR, String> {
        unsafe {
            let query = format!("SELECT __PATH FROM {}", class_name);
            let flags = WBEM_GENERIC_FLAG_TYPE(
                WBEM_FLAG_FORWARD_ONLY.0 | WBEM_FLAG_RETURN_IMMEDIATELY.0,
            );
            let enumerator = self
                .svc()?
                .ExecQuery(
                    &BSTR::from("WQL"),
                    &BSTR::from(query),
                    flags,
                    None,
                )
                .map_err(|e| format!("ExecQuery({class_name}) failed: {e}"))?;

            let mut objects = [None::<IWbemClassObject>];
            let mut returned = 0u32;
            enumerator
                .Next(2000, &mut objects, &mut returned)
                .ok()
                .map_err(|e| format!("{class_name} enumeration failed: {e}"))?;

            let object = objects[0]
                .as_ref()
                .ok_or_else(|| format!("{class_name} instance not found"))?;

            let mut path = VARIANT::default();
            object
                .Get(&BSTR::from("__PATH"), 0, &mut path, None, None)
                .map_err(|e| format!("Get(__PATH) failed: {e}"))?;
            BSTR::try_from(&path).map_err(|e| format!("__PATH is not a string: {e}"))
        }
    }

    /// Execute Acer BatteryControl.SetBatteryHealthControl(uBatteryNo=1, uFunctionMask=mask, uFunctionStatus=1/0)
    /// mask=1 toggles the 80% charge-limit flag; mask=2 toggles the calibration
    /// (discharge-while-attached) cycle.
    pub fn execute_acer_battery_control(&self, mask: u8, enable: bool) -> Result<u32, String> {
        unsafe {
            let class_bstr = BSTR::from("BatteryControl");
            let method_bstr = BSTR::from("SetBatteryHealthControl");
            let instance_path = self.first_instance_path("BatteryControl")?;

            let mut class_obj: Option<IWbemClassObject> = None;
            self.svc()?
                .GetObject(&class_bstr, Default::default(), None, Some(&mut class_obj), None)
                .map_err(|e| format!("GetObject(BatteryControl) failed: {e}"))?;

            let class_obj = class_obj.ok_or_else(|| "BatteryControl ClassObject is null".to_string())?;

            let mut in_params_def: Option<IWbemClassObject> = None;
            class_obj
                .GetMethod(&method_bstr, 0, &mut in_params_def, std::ptr::null_mut())
                .map_err(|e| format!("GetMethod(SetBatteryHealthControl) failed: {e}"))?;

            let in_params_def = in_params_def.ok_or_else(|| "InParams definition is null".to_string())?;
            let in_instance = in_params_def
                .SpawnInstance(0)
                .map_err(|e| format!("SpawnInstance failed: {e}"))?;

            // 1. uBatteryNo = 1 (VT_UI1)
            let var_batt_no = VARIANT::from(1u8);
            in_instance
                .Put(&BSTR::from("uBatteryNo"), 0, &var_batt_no, 0)
                .map_err(|e| format!("Put(uBatteryNo) failed: {e}"))?;

            // 2. uFunctionMask (1 = charge limit, 2 = calibration)
            let var_mask = VARIANT::from(mask);
            in_instance
                .Put(&BSTR::from("uFunctionMask"), 0, &var_mask, 0)
                .map_err(|e| format!("Put(uFunctionMask) failed: {e}"))?;

            // 3. uFunctionStatus = 1 (enable 80% limit) or 0 (disable)
            let status_val: u8 = if enable { 1 } else { 0 };
            let var_status = VARIANT::from(status_val);
            in_instance
                .Put(&BSTR::from("uFunctionStatus"), 0, &var_status, 0)
                .map_err(|e| format!("Put(uFunctionStatus) failed: {e}"))?;

            // 4. uReservedIn = 5-element byte array (VT_ARRAY | VT_UI1)
            let psa = SafeArrayCreateVector(VT_UI1, 0, 5);
            if psa.is_null() {
                return Err("SafeArrayCreateVector failed".to_string());
            }
            let mut var_reserved = VARIANT::default();
            let raw_ptr = &mut var_reserved as *mut VARIANT as *mut u8;
            *(raw_ptr as *mut u16) = VT_ARRAY.0 | VT_UI1.0;
            *(raw_ptr.add(8) as *mut *mut std::ffi::c_void) = psa as *mut _;
            in_instance
                .Put(&BSTR::from("uReservedIn"), 0, &var_reserved, 0)
                .map_err(|e| format!("Put(uReservedIn) failed: {e}"))?;
            let mut out_params: Option<IWbemClassObject> = None;
            let services = self.svc()?;
            let res = services
                .ExecMethod(
                    &instance_path,
                    &method_bstr,
                    Default::default(),
                    None,
                    &in_instance,
                    Some(&mut out_params),
                    None,
                );

            res.map_err(|e| format!("ExecMethod(SetBatteryHealthControl) failed: {e}"))?;

            Ok(0)
        }
    }
    pub fn execute_method_1_bool(
        &self,
        class_name: &str,
        method_name: &str,
        arg: (&str, bool),
    ) -> Result<(), String> {
        unsafe {
            let class_bstr = BSTR::from(class_name);
            let method_bstr = BSTR::from(method_name);

            let mut class_obj: Option<IWbemClassObject> = None;
            self.svc()?
                .GetObject(&class_bstr, Default::default(), None, Some(&mut class_obj), None)
                .map_err(|e| format!("GetObject({class_name}) failed: {e}"))?;

            let class_obj = class_obj.ok_or_else(|| "ClassObject is null".to_string())?;

            let mut in_params_def: Option<IWbemClassObject> = None;
            class_obj
                .GetMethod(&method_bstr, 0, &mut in_params_def, std::ptr::null_mut())
                .map_err(|e| format!("GetMethod({method_name}) failed: {e}"))?;

            let in_params_def = in_params_def.ok_or_else(|| "InParams definition is null".to_string())?;
            let in_instance = in_params_def
                .SpawnInstance(0)
                .map_err(|e| format!("SpawnInstance failed: {e}"))?;

            let var = VARIANT::from(arg.1);
            in_instance
                .Put(&BSTR::from(arg.0), 0, &var, 0)
                .map_err(|e| format!("Put({}) failed: {e}", arg.0))?;

            let mut out_params: Option<IWbemClassObject> = None;
            self.svc()?
                .ExecMethod(
                    &class_bstr,
                    &method_bstr,
                    Default::default(),
                    None,
                    &in_instance,
                    Some(&mut out_params),
                    None,
                )
                .map_err(|e| format!("ExecMethod({method_name}) failed: {e}"))?;

            Ok(())
        }
    }
}

/// Releases our COM reference after the WMI proxy: fields drop after this runs.
impl Drop for WmiConnection {
    fn drop(&mut self) {
        self.services = None;
        if self.owns_com {
            unsafe { CoUninitialize() };
        }
    }
}

/// OS caption + build number from root\CIMV2\Win32_OperatingSystem.
pub fn query_os_description() -> Result<String, String> {
    let conn = WmiConnection::connect_namespace(r"ROOT\CIMV2")?;
    let obj = conn.query_first_instance("Win32_OperatingSystem")?;
    let caption = WmiConnection::read_opt_string(&obj, "Caption").unwrap_or_default();
    let build = WmiConnection::read_opt_string(&obj, "BuildNumber").unwrap_or_default();
    Ok(format!("{caption} (build {build})"))
}

fn connect_services(namespace: &str) -> Result<IWbemServices, String> {
    unsafe {
        let locator: IWbemLocator = CoCreateInstance(&WbemLocator, None, CLSCTX_INPROC_SERVER)
            .map_err(|e| format!("Failed to create WbemLocator: {e}"))?;

        let resource = BSTR::from(namespace);
        let services = locator
            .ConnectServer(&resource, None, None, None, 0, None, None)
            .map_err(|e| format!("Failed to connect to {namespace}: {e}"))?;

        // Set proxy blanket for security (RPC_C_AUTHN_WINNT = 10, RPC_C_AUTHZ_NONE = 0)
        let _ = CoSetProxyBlanket(
            &services,
            10, // RPC_C_AUTHN_WINNT
            0,  // RPC_C_AUTHZ_NONE
            PCWSTR::null(),
            RPC_C_AUTHN_LEVEL_DEFAULT,
            RPC_C_IMP_LEVEL_IMPERSONATE,
            None,
            EOAC_NONE,
        );

        Ok(services)
    }
}
