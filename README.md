# Project Engage — Universal Laptop Charge Limiter ⚡

> **Architecture:** Zero-Polling ($0.00\%$ Idle CPU), Anti-Cheat Safe (Native ACPI/WMI), Ultra-Lightweight Rust ($< 400\text{ KB}$), Cyber-Industrial Double-Buffered GDI Telemetry UI.

---

## ⚡ Hardware ACPI Notice for Acer Laptops (e.g. Nitro AN515-45)

* **Hardware Limit Ceiling:** Acer laptops implement Battery Care Mode directly inside the motherboard's Embedded Controller (EC). The hardware EC natively enforces an **80% charge ceiling**.
* When setting any conservation preset (`70%`, `80%`, or `90%`), the app engages Acer's native ACPI `BatteryControl.SetBatteryHealthControl` firmware hook.
* **If your battery is currently above 80% (e.g. 91%):** Enabling the limit commands the EC to **immediately stop charging and switch to AC Bypass mode**. The battery will not receive further charging current and will slowly settle to 80%.
* **Administrator Rights:** Modifying ACPI firmware registers via `ROOT\WMI` requires Windows Administrator permissions. `ProjectEngage.exe` now includes a native UAC manifest and will automatically install the background Windows Service running as `LocalSystem` for zero-friction 24/7 protection.

---

## 🚀 Quick Start Guide

### 1. Launching the App
* **Double-click** [`ProjectEngage.exe`](file:///c:/Users/Adyatma%20Ruliff%20B/Documents/Archive/P/Project/Engage/ProjectEngage.exe) and approve the standard Windows UAC prompt.
* A battery icon will appear in the **Windows System Tray** (next to the taskbar clock).
* The app automatically registers and runs the background protection engine as an elevated Windows Service.

### 2. Setting Charge Limits
* **Left-click** the System Tray icon to open the **Cyber-Industrial Dashboard**.
* Select `[ 80% ]` (or `[ 70% ]` / `[ 90% ]`).
* Notice the status update to `AC BYPASS (PROTECTED)` once charging is halted by the EC.
* Toggle **Auto-Start on System Boot** to keep the app active on every restart.

### 3. Clean 1-Click Uninstall
* **Double-click** [`Uninstall.exe`](file:///c:/Users/Adyatma%20Ruliff%20B/Documents/Archive/P/Project/Engage/Uninstall.exe) to remove all services, registry keys, and configurations.
