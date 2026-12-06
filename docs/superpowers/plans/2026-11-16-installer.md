# Installer Design

## Problem
The user wants a single `.exe` that can be copied to another laptop and run to install Project Engage, removing the need to ship separate `ProjectEngage.exe`, `engage-service.exe`, and `Uninstall.exe`. The installer must run as a one‑file self‑contained executable that leaves the system ready for immediate use.

## Solution (Approved Approach A)
Create a new Rust crate `engage‑installer` that embeds the three release binaries via `include_bytes!`, writes them to `C:\Program Files\ProjectEngage`, installs and starts the Windows Service, enables boot‑autostart, and registers the app in Add/Remove Programs. The installer self‑elevates (UAC) and cleans any existing installation before extracting.

## Design Details

### Installer Executable (`Setup.exe`)
- Entry point: `crates/engage-installer/src/main.rs`
- Self‑elevates if not running as Administrator (ShellExecuteW "runas")
- Writes three embedded binaries to `C:\Program Files\ProjectEngage\` as `ProjectEngage.exe`, `engage-service.exe`, `Uninstall.exe`

### Service‑Install Behavior
- The installer calls `sc create` + `sc start` directly with the fixed Program Files path (same format as `engage-service::install_service`). The UI’s own `--install` path is not used, because the installer knows the exact destination path up front.

### Service Installation
- `sc create ProjectEngage binPath="C:\Program Files\ProjectEngage\engage-service.exe" --service DisplayName="Project Engage Charge Limiter Service" start=auto`
- `sc start ProjectEngage`

### Autostart
- Writes the Run‑key: `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` → "ProjectEngage" = `"C:\Program Files\ProjectEngage\ProjectEngage.exe"`
- Consistent with UI’s toggle and with `engage-ui::autostart.rs`

### Add/Remove Programs (ARP)
- Writes `HKLM\Software\Microsoft\Windows\CurrentVersion\Uninstall\ProjectEngage` with:
  - DisplayName, DisplayVersion, Publisher
  - UninstallString = `"C:\Program Files\ProjectEngage\Uninstall.exe"`
  - DisplayIcon = `"C:\Program Files\ProjectEngage\ProjectEngage.exe"`
  - NoModify = 1 (prevents modification via Windows installer)

### Behavior After Installation
- Immediately launches `ProjectEngage.exe` so the user sees the tray icon and dashboard
- Shows a MessageBox summarizing what was installed

### File Structure
- `crates/engage-installer/` (new, excluded from workspace)
- `Cargo.toml` with `winreg` and `windows` (same deps as `engage‑uninstaller`)
- Payload: three binaries embedded with `include_bytes!("../../target/release/engage‑ui.exe")`, etc.
- The installer is excluded from the workspace (in `Cargo.toml`), built explicitly after the app crates

### Build Steps
1. Build the application crates:
   ```powershell
   cargo build --release
   ```
2. Build the installer crate (writes into the same `target/release`):
   ```powershell
   cargo build --release --manifest-path crates/engage-installer/Cargo.toml
   ```
3. The result is `crates/engage-installer/target/release/engage-installer.exe` (the crate is workspace-excluded, so its target dir is inside the crate). Copy/rename it to `ProjectEngage-Setup.exe` for distribution. The installer is single‑file: no loose DLLs, no helper scripts.

### Risks / Mitigation
- First install builds are simple: the installer crate needs the three binaries to exist; failure is clear.
- Race conditions: the installer kills any existing `ProjectEngage.exe` and `engage-service.exe` before extracting, preventing locks.
- If a previous installation fails, the clean‑up steps will attempt to stop/delete a non‑existent service; they use `status()`‑ignore errors.
- Installer’s ACL is tight because the UI’s `--install` path also self‑elevates and checks service running; but the installer runs independently with its own installer‑executable elevation.

### Verification
- After the installer runs:
  - `sc query ProjectEngage` → `STATE: RUNNING`
  - `HKLM\...\Run` contains "ProjectEngage" → autostart enabled
  - `HKLM\...\Uninstall` entry visible in Windows Settings → Programs & Features
  - `C:\Program Files\ProjectEngage\` contains `ProjectEngage.exe`, `engage-service.exe`, `Uninstall.exe`
  - Log file `%TEMP%\project_engage_installer.log` records each step
- UX: UAC prompt shown when not admin, clear success message.

## Files Changed / Added
- **New:** `crates/engage-installer/` (crate)
- **Updated:** Workspace `Cargo.toml` → `exclude = ["crates/engage-installer"]`
- **Docs:** `docs/superpowers/plans/2026-11-16-installer.md` (this file)

## Test Checklist
- [x] Installer self‑elevates correctly (ran via `Start-Process -Verb RunAs`)
- [x] Creates installation folder and writes binaries (`C:\Program Files\ProjectEngage\` has all 3 exes)
- [x] Installs and starts the service (`sc query` → STATE RUNNING, BINARY_PATH_NAME points at Program Files)
- [x] Sets boot‑autostart (HKCU Run key = `"C:\Program Files\ProjectEngage\ProjectEngage.exe"`)
- [x] Registers an ARP entry visible in Programs & Features (DisplayName + UninstallString verified)
- [x] After launch, UI connects to the service (UI log: `IPC connected to Windows Service (attempt 0)`, tray icon added)
- [x] Installer log written to `%TEMP%\project_engage_installer.log` (`installing...` → `install complete`)
- [ ] Uninstall.exe works after install-from-Program-Files (not re-run here; would tear down the live install)
- [ ] Failure-path MessageBox (e.g. disk write error) not exercised; code path reviewed only

## Approving the Design
Please review the installer design and let me know if you approve. If yes, I'll invoke the writing‑plans skill to create a task list and start implementing.