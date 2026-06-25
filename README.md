# PhoneControl

A rust-based desktop application paired with an Android companion app to control your phone, mirror its screen, and receive notifications directly on your Linux desktop.

## Features

- **Screen Mirroring & Control**: Uses bundled `scrcpy` to view and interact with your device.
- **System Notifications**: Forwards notifications from your phone to your Linux desktop using the system notification daemon.
- **Wireless Connection**: Connect to devices over Wi-Fi/ADB wireless.
- **Convenience Controls**: Hardware keys (Power, Home, Back, Volume, Media play/pause) can be triggered from the desktop interface.
- **File Transfer**: Easily push files to your phone.
- **Standalone Binary**: All necessary binaries (`adb`, `scrcpy`, `scrcpy-server`, and the Android companion APK) are embedded directly in the Rust desktop application and extracted to `~/.local/share/phonecontrol/bin/` on startup.

## Project Structure

- `desktop/`: The Rust GUI application built with Slint.
- `android/`: The Android companion app that forwards notifications and connects to the desktop client.
- `thirdparty/`: Download scripts or caches (ignored in Git).

## Requirements

- **Linux Desktop**: System notification server (compatible with KDE, GNOME, etc.).
- **Android Device**: USB debugging enabled.
