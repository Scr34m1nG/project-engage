# PRODUCT REQUIREMENTS DOCUMENT (PRD)
## Project Name: Project Engage — Universal x86_64 Laptop Charge Limiter

### 1. Executive Summary & Core Vision
**Project Engage** adalah aplikasi desktop sistem (*system utility*) ultra-ringan untuk Windows (`x86_64`) yang dibangun menggunakan bahasa **Rust**. Aplikasi ini bertugas membatasi pengisian daya baterai laptop pada batas **70%, 80%, atau 90%** (serta mode **100% One-Shot**) secara otomatis lintas merk dan seri laptop.

**Project Engage** dirancang untuk menggantikan aplikasi bawaan pabrik (*OEM bloatware*) yang berat dan sering gagal menahan batas *charging* setelah laptop masuk ke mode *Sleep / Modern Standby*. Aplikasi ini wajib berjalan di *background* tanpa mengganggu performa *gaming* kompetitif maupun komputasi berat, serta **100% aman dari pemblokiran Kernel Anti-Cheat** (Riot Vanguard, EasyAntiCheat, BattlEye).

---

### 2. Non-Negotiable Performance & Security Guardrails (Strict Rules for AI Agent)
1. **Zero CPU Polling ($0.00\%$ Idle CPU):** DILARANG menggunakan `loop { sleep() }` untuk mengecek status baterai secara berkala. Semua pemicu wajib berbasis *Windows Power Events* (`RegisterPowerSettingNotification`).
2. **Ultra-Low Memory Footprint:**
   * Proses Background Service (`engage-service.exe`): Maksimal penggunaan RAM di bawah $2.5\text{ MB}$ (*Private Working Set*).
   * Proses Tray & UI (`engage-ui.exe`): $0\text{ MB}$ VRAM/GPU saat jendela UI ditutup (*Ephemeral Window Lifecycle*).
3. **Anti-Cheat Safe (No Custom Kernel Drivers):** DILARANG menggunakan driver pihak ketiga yang rawan diblokir seperti `WinRing0` atau `inpoutx64`. Semua komunikasi ke *Embedded Controller* (EC) wajib melewati jalur resmi **Windows Management Instrumentation (WMI) / ACPI (`root\WMI`)** bawaan manufaktur.
4. **Target Architecture:** `x86_64-pc-windows-msvc` (Pure Native Binary, tanpa ketergantungan WebView2/Electron).

---

### 3. System Architecture & Process Separation

Sistem dibagi menjadi **2 proses independen** yang berkomunikasi melalui **Windows Named Pipes IPC**:

```text
[ SESSION 1: USER SPACE ]
  engage-ui.exe (System Tray Icon + Ephemeral Flyout Window)
  - Saat idle: Hanya ikon System Tray (~1.2 MB RAM, 0 GPU).
  - Saat diklik: Membuka Flyout UI (320x260 px) dengan CPU Software Rendering.
  - Saat kehilangan fokus (Lost Focus): Menghancurkan instance window & membebaskan memori.
          |
          |  Named Pipe IPC: \\.\pipe\ProjectEngageIPC (Newline-delimited JSON)
          v
[ SESSION 0: SYSTEM SPACE ]
  engage-service.exe (Windows Service berjalan sebagai LocalSystem)
  - Mendengarkan Windows Kernel Power Events:
    1. Boot / Service Start
    2. Resume dari Modern Standby / Sleep / Hibernate (PBT_APMRESUMEAUTOMATIC)
    3. Perubahan sumber daya AC/DC (GUID_ACDC_POWER_SOURCE)
    4. Perubahan persentase baterai (GUID_BATTERY_PERCENTAGE_REMAINING)
  - Mengeksekusi perintah limit ke driver ACPI/WMI sesuai merk laptop yang terdeteksi.
```

---

### 4. Repository & Cargo Workspace Structure

AI Agent harus menginisialisasi project sebagai **Rust Cargo Workspace** dengan struktur direktori berikut:

```text
project-engage/
├── Cargo.toml                  # Workspace root & release profile optimizations
├── PRD.md                      # Dokumen spesifikasi ini
├── config/
│   └── default_config.json     # Konfigurasi default (limit: 80, one_shot: false)
└── crates/
    ├── engage-ipc/             # Shared structs untuk komunikasi Named Pipe & Config
    │   ├── Cargo.toml
    │   └── src/lib.rs
    ├── engage-hal/             # Hardware Abstraction Layer (SMBIOS Detect + WMI Drivers)
    │   ├── Cargo.toml
    │   └── src/
    │       ├── lib.rs
    │       ├── detector.rs     # Pembacaan Registry SMBIOS super cepat (< 0.1 ms)
    │       ├── traits.rs       # Trait ChargeController & CapabilityTier
    │       └── vendors/
    │           ├── mod.rs
    │           ├── asus.rs     # ASUS ATK ACPI WMI
    │           ├── lenovo.rs   # Lenovo ThinkPad & Legion/IdeaPad VPC WMI
    │           ├── msi.rs      # MSI EC WMI
    │           ├── acer.rs     # Acer WMI Battery Control
    │           └── mock.rs     # Fallback / Simulator untuk testing di PC/VM
    ├── engage-service/         # Windows Service (Session 0 Event-Driven Engine)
    │   ├── Cargo.toml
    │   └── src/
    │       ├── main.rs         # Entry point Service & CLI (--install, --uninstall, --console)
    │       ├── power_events.rs # Win32 RegisterPowerSettingNotification handler
    │       ├── ipc_server.rs   # Named Pipe Server (asynchronous / non-blocking)
    │       └── state.rs        # Penyimpanan konfigurasi ke C:\ProgramData\ProjectEngage\config.json
    └── engage-ui/              # System Tray & Ephemeral Flyout GUI (Session 1)
        ├── Cargo.toml
        └── src/
            ├── main.rs         # Single-instance mutex + System Tray loop
            ├── ipc_client.rs   # Named Pipe Client untuk kirim perintah ke Service
            └── flyout.rs       # Jendela UI ringan (320x260) untuk pilih 70%, 80%, 90%, 100%
```

---

### 5. Tech Stack & Crate Dependencies

#### A. Root `Cargo.toml` Optimization Profile
Wajib disertakan di root `Cargo.toml` untuk menghasilkan binary berukuran di bawah $1\text{ MB}$ dan efisiensi cache CPU maksimal pada arsitektur `x86_64`:

```toml
[workspace]
members = [
    "crates/engage-ipc",
    "crates/engage-hal",
    "crates/engage-service",
    "crates/engage-ui",
]
resolver = "2"

[profile.release]
opt-level = "z"
lto = true
codegen-units = 1
panic = "abort"
strip = true
```

#### B. Daftar Crate Utama
* **OS & Win32 API:** `windows-sys` atau `windows` (v0.58+) dengan fitur: `Win32_System_Power`, `Win32_System_Pipes`, `Win32_System_Services`, `Win32_UI_WindowsAndMessaging`.
* **Windows Service Wrapper:** `windows-service` (v0.7+).
* **Registry & WMI:** `winreg` (v0.52+) untuk SMBIOS detection, `wmi` (v0.14+) untuk eksekusi metode ACPI di namespace `root\WMI`.
* **Serialization:** `serde` dan `serde_json`.
* **System Tray & UI:** `tray-icon` untuk ikon *system tray* native Win32, serta **`slint`** (dengan backend `renderer-software` agar $0\%$ pemakaian GPU) atau **`egui`/`eframe`** (mode on-demand window) untuk Flyout UI.

---

### 6. Detailed Functional Requirements (FR)

#### FR-1: Fast SMBIOS Auto-Detection (`crates/engage-hal/src/detector.rs`)
* Jangan gunakan query WMI `Win32_ComputerSystem` untuk deteksi awal karena lambat.
* Baca langsung dari Windows Registry: `HKEY_LOCAL_MACHINE\HARDWARE\DESCRIPTION\System\BIOS`.
* Ekstrak nilai string:
  * `SystemManufacturer` (contoh: `ASUSTeK COMPUTER INC.`, `LENOVO`, `Micro-Star International Co., Ltd.`, `Acer`).
  * `SystemProductName` (contoh: `ROG Zephyrus`, `ThinkPad`, `Legion`, `Nitro`).
* Cocokkan string tersebut (case-insensitive) untuk menginisialisasi implementasi `Box<dyn ChargeController>` yang sesuai. Jika dijalankan di PC Desktop atau VM saat proses *development*, otomatis gunakan `MockController` agar aplikasi tidak *crash* dan tetap bisa diuji penuh.

#### FR-2: Two-Tier Hardware Abstraction Layer (`crates/engage-hal/src/traits.rs`)
Setiap *controller* vendor wajib mengimplementasikan trait berikut:

```rust
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum CapabilityTier {
    /// Hardware EC mendukung input angka langsung (70%, 80%, 90%, 100%)
    NativeVariableLimit,
    /// Hardware EC hanya mendukung saklar ON/OFF atau batas tetap;
    /// butuh kontrol dinamis berbasis event dari Service untuk 70%, 80%, 90%
    FixedToggleWithHysteresis,
    /// Mode simulasi jika hardware belum didukung / dijalankan di Desktop PC
    Simulated,
}

pub trait ChargeController: Send + Sync {
    fn vendor_name(&self) -> &'static str;
    fn model_name(&self) -> &str;
    fn capability_tier(&self) -> CapabilityTier;
    fn apply_limit(&self, target_percent: u8) -> Result<(), String>;
    fn set_charging_enabled(&self, enabled: bool) -> Result<(), String>;
}
```

**Matriks Implementasi Vendor di `engage-hal`:**

| Vendor | Jalur WMI / ACPI (`root\WMI`) | Tipe Dukungan | Detail Implementasi |
| :--- | :--- | :--- | :--- |
| **ASUS** | Class: `AsusAtkWmi_WMNB` <br> Method: `DEVS(u32 dev_id, u32 ctrl_param)` | `NativeVariableLimit` | Kirim `dev_id = 0x00120057` (RSOC Battery Limit) dan `ctrl_param = 70 / 80 / 90 / 100`. |
| **Lenovo (ThinkPad)** | Registry / Power Manager ACPI atau WMI `LENOVO_BATTERY` | `NativeVariableLimit` | Set `ChargeStopThreshold` ke `70 / 80 / 90` dan `ChargeStartThreshold` ke $\text{target} - 5$. |
| **Lenovo (IdeaPad / LOQ / Legion)** | Class: `LENOVO_GAMEZONE_DATA` atau VPC ACPI Conservation Mode | `FixedToggleWithHysteresis` | Mendukung *Conservation Mode* via WMI; gunakan *Event Listener* untuk memicu *Stop Charge* saat persen baterai menyentuh target (70/80/90%) dan nyalakan kembali saat turun $5\%$ di bawah target (*Hysteresis*). |
| **MSI** | Class: `MSI_WMI` / EC Battery Threshold (`0xEF` / `0xD7`) | `NativeVariableLimit` | Tulis nilai $\text{target\_percent} + \text{0x80}$ (bit 7 aktif) untuk mengunci batas *charge*. |
| **Acer** | Class: `AcerBatteryControl` / WMI Health Mode | `FixedToggleWithHysteresis` | Kontrol *Battery Health Mode* via WMI dikombinasikan dengan event persentase baterai. |
| **Mock (Dev Fallback)** | Memory State & File Log | `Simulated` | Menyimpan status limit di memori untuk keperluan pengujian UI dan IPC di mesin apa pun. |

#### FR-3: Event-Driven Background Service (`crates/engage-service`)
1. **Dual-Mode Execution:** Binary `engage-service.exe` harus mendukung argumen CLI:
   * `--console`: Menjalankan logika service sebagai aplikasi terminal biasa (sangat penting untuk *debugging* dan pengujian otomatis di Antigravity).
   * `--install` / `--uninstall`: Mendaftarkan atau menghapus binary dari Windows Service Control Manager (SCM).
   * Tanpa argumen: Berjalan sebagai Windows Service resmi (`LocalSystem`).
2. **Power Event Subscription (Win32 API):**
   * Daftarkan *notification callback* menggunakan `RegisterPowerSettingNotification` untuk mendengarkan:
     * `PBT_APMRESUMEAUTOMATIC` (Laptop baru bangun dari Sleep / Hibernate / Modern Standby) $\rightarrow$ **Wajib langsung menembakkan ulang `apply_limit(current_limit)` ke hardware EC** karena EC sering ter-reset saat standby.
     * `GUID_ACDC_POWER_SOURCE` (Perubahan status colok/cabut *charger*) $\rightarrow$ Jika `one_shot_100` sedang aktif dan charger dicabut setelah mencapai penuh, otomatis kembalikan limit ke nilai sebelumnya (misal $80\%$).
     * `GUID_BATTERY_PERCENTAGE_REMAINING` (Hanya memproses logika jika baterai naik/turun $1\%$) $\rightarrow$ Digunakan untuk laptop **Tier 2** (mengaktifkan *Stop Charge* saat persentase mencapai 70/80/90% dan mengaktifkan *Start Charge* saat turun $5\%$ di bawah target) serta mengecek apakah mode **100% One-Shot** sudah tercapai.
3. **Persistent Config:** Simpan pengaturan pengguna di `C:\ProgramData\ProjectEngage\config.json`.

#### FR-4: Named Pipe IPC Protocol (`crates/engage-ipc`)
Gunakan Named Pipe `\\.\pipe\ProjectEngageIPC` dengan format pesan JSON per baris (*newline-delimited JSON*):

```rust
#[derive(serde::Serialize, serde::Deserialize, Debug, Clone)]
pub enum IpcRequest {
    GetStatus,
    SetLimit { percent: u8 },         // Hanya menerima 70, 80, 90, atau 100
    SetOneShotFull { enabled: bool }, // Mode 100% sekali pakai lalu auto-reset ke limit sebelumnya
}

#[derive(serde::Serialize, serde::Deserialize, Debug, Clone)]
pub struct IpcResponse {
    pub success: bool,
    pub vendor: String,
    pub model: String,
    pub capability: String,
    pub active_limit: u8,
    pub previous_limit: u8,
    pub one_shot_active: bool,
    pub battery_percent: u8,
    pub is_plugged_in: bool,
    pub is_charging: bool,
    pub message: String,
}
```

#### FR-5: System Tray & Ephemeral Flyout UI (`crates/engage-ui`)
1. **System Tray Icon:**
   * Menampilkan *tooltip* dinamis saat kursor diarahkan (contoh: `Project Engage: Limit 80% | Baterai 79% (AC Bypass)`).
   * Klik Kanan memunculkan *Native Win32 Context Menu* instan:
     * `[x] Limit 70% (Maksimal Awet)`
     * `[ ] Limit 80% (Rekomendasi Harian)`
     * `[ ] Limit 90% (Mobilitas)`
     * `---`
     * `[ ] Full Charge 100% Sekali Saja`
     * `---`
     * `Buka Panel Project Engage`
     * `Keluar UI (Service Tetap Jalan)`
2. **Simple Flyout Window ($320 \times 260\text{ px}$):**
   * Muncul di pojok kanan bawah layar (dekat System Tray) saat ikon diklik kiri atau menu *Buka Panel Project Engage* dipilih.
   * Menampilkan:
     * Header: Nama **Project Engage**, Merk & Seri Laptop yang terdeteksi otomatis + Status Driver ACPI.
     * Indikator Baterai: Persentase saat ini, status (*Charging* / *AC Bypass - Protected* / *On Battery*).
     * 3 Tombol Segmen Besar: **`70%`**, **`80%`**, **`90%`**.
     * 1 Tombol Toggle: **`100% Sekali Pakai (Auto-Reset)`**.
   * **Ephemeral Memory Rule:** Saat jendela Flyout ditutup atau kehilangan fokus, sumber daya UI harus dilepas sepenuhnya agar penggunaan RAM `engage-ui.exe` kembali ke $\sim 1.5\text{ MB}$ dan $0\%$ GPU.

---

### 7. Phased Implementation Plan (Instruksi Eksekusi untuk Antigravity)

AI Agent di Antigravity wajib mengerjakan project ini secara bertahap dan melakukan verifikasi `cargo check` / `cargo test` di setiap fase:

* **Phase 1 — Workspace & Shared IPC Protocol (`engage-ipc`):**
  Buat struktur Cargo Workspace dan implementasikan semua struct `IpcRequest`, `IpcResponse`, serta skema konfigurasi di `crates/engage-ipc`. Pastikan lolos `cargo check`.
* **Phase 2 — Hardware Abstraction Layer & Auto-Detector (`engage-hal`):**
  Implementasikan pembacaan Registry SMBIOS di `detector.rs`, trait `ChargeController`, modul vendor (`asus.rs`, `lenovo.rs`, `msi.rs`, `acer.rs`), dan `mock.rs`. Buat unit test untuk memastikan deteksi merk laptop berjalan di bawah $1\text{ ms}$.
* **Phase 3 — Event-Driven Background Service (`engage-service`):**
  Implementasikan pembacaan status baterai Win32 (`GetSystemPowerStatus`), *Named Pipe Server*, penyimpanan `config.json`, dan pendengar event daya `RegisterPowerSettingNotification`. Sertakan flag `--console` agar service bisa dites langsung dari terminal.
* **Phase 4 — System Tray & Ephemeral Flyout UI (`engage-ui`):**
  Implementasikan *Named Pipe Client*, ikon *System Tray* dengan menu klik kanan native, serta jendela Flyout UI ringan dengan tombol **70%, 80%, 90%, dan 100% One-Shot**.
* **Phase 5 — Release Build & Footprint Verification:**
  Jalankan `cargo build --release --target x86_64-pc-windows-msvc`, pastikan ukuran binary minimal dan uji komunikasi antara `engage-service.exe --console` dengan `engage-ui.exe`.

---

### 8. Antigravity Kickoff Prompt

Salin dan tempelkan perintah di bawah ini ke *chatbox* agen Antigravity untuk memulai eksekusi otomatis:

```text
Baca file @PRD.md secara menyeluruh. Kamu sekarang bertindak sebagai Senior Windows Systems Architect (Rust).

Tugasmu adalah membangun "Project Engage" sesuai arsitektur, struktur Cargo Workspace, dan Non-Negotiable Guardrails yang tertulis di PRD.md (x86_64 Windows, 0% CPU polling, Event-Driven Win32 API, Anti-Cheat safe WMI/ACPI, dan Ephemeral UI).

Kerjakan secara berurutan dari Phase 1 hingga Phase 5:
1. Mulai dengan men-scaffold Cargo Workspace dan mengimplementasikan Phase 1 (`crates/engage-ipc`) serta Phase 2 (`crates/engage-hal` termasuk SMBIOS Registry auto-detector dan vendor controllers).
2. Jalankan `cargo check` di terminal setiap kali selesai satu crate untuk memastikan tidak ada error kompilasi di Windows x86_64.
3. Lanjutkan ke Phase 3 (`crates/engage-service` dengan dukungan mode `--console` untuk testing) dan Phase 4 (`crates/engage-ui`).
4. Setelah semua fase selesai dikompilasi, jalankan tes integrasi singkat dengan menyalakan `engage-service` dalam mode `--console` dan mengecek respons IPC-nya.

Mulai eksekusi Phase 1 dan Phase 2 sekarang.
```