slint::include_modules!();

use std::fs::{File, Permissions};
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use slint::{ModelRc, VecModel, ComponentHandle, Model};
use tokio::sync::Mutex;
use tokio::io::AsyncBufReadExt;

// Extract embedded binaries to ~/.local/share/phonecontrol/bin/
fn extract_binaries() -> Result<(PathBuf, PathBuf, PathBuf, PathBuf), String> {
    let data_dir = dirs::data_local_dir()
        .ok_or_else(|| "Could not locate local data directory".to_string())?
        .join("phonecontrol");
    let bin_dir = data_dir.join("bin");
    std::fs::create_dir_all(&bin_dir)
        .map_err(|e| format!("Failed to create bin dir: {}", e))?;

    let adb_path = bin_dir.join("adb");
    let scrcpy_path = bin_dir.join("scrcpy");
    let server_path = bin_dir.join("scrcpy-server");
    let apk_path = bin_dir.join("companion.apk");

    // Bytes embedded via include_bytes!
    let adb_bytes = include_bytes!("../resources/adb");
    let scrcpy_bytes = include_bytes!("../resources/scrcpy");
    let server_bytes = include_bytes!("../resources/scrcpy-server");
    let apk_bytes = include_bytes!("../resources/companion.apk");

    fn write_binary(path: &PathBuf, bytes: &[u8], is_exec: bool) -> Result<(), String> {
        // Skip writing if the file already exists and has the correct size
        if path.exists() && std::fs::metadata(path).map(|m| m.len() == bytes.len() as u64).unwrap_or(false) {
            return Ok(());
        }
        let mut file = File::create(path)
            .map_err(|e| format!("Failed to create file {:?}: {}", path, e))?;
        file.write_all(bytes)
            .map_err(|e| format!("Failed to write bytes to {:?}: {}", path, e))?;
        if is_exec {
            std::fs::set_permissions(path, Permissions::from_mode(0o755))
                .map_err(|e| format!("Failed to set permissions on {:?}: {}", path, e))?;
        }
        Ok(())
    }

    write_binary(&adb_path, adb_bytes, true)?;
    write_binary(&scrcpy_path, scrcpy_bytes, true)?;
    write_binary(&server_path, server_bytes, false)?;
    write_binary(&apk_path, apk_bytes, false)?;

    Ok((adb_path, scrcpy_path, server_path, apk_path))
}

// Get list of attached devices and query their model names via ADB
async fn get_device_list(adb_path: &PathBuf) -> Result<Vec<DeviceInfo>, String> {
    let adb_str = adb_path.to_string_lossy().to_string();
    let output = tokio::process::Command::new(&adb_str)
        .arg("devices")
        .output()
        .await
        .map_err(|e| format!("Failed to execute adb: {}", e))?;

    let stdout = String::from_utf8_lossy(&output.stdout);
    let mut devices = Vec::new();

    for line in stdout.lines() {
        if line.starts_with("List of devices") || line.trim().is_empty() {
            continue;
        }
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() >= 2 {
            let id = parts[0].to_string();
            let status = parts[1].to_string();
            
            // Try to get actual device model name
            let model_output = tokio::process::Command::new(&adb_str)
                .arg("-s")
                .arg(&id)
                .arg("shell")
                .arg("getprop")
                .arg("ro.product.model")
                .output()
                .await;

            let name = if let Ok(out) = model_output {
                let name_str = String::from_utf8_lossy(&out.stdout).trim().to_string();
                if name_str.is_empty() {
                    id.clone()
                } else {
                    name_str
                }
            } else {
                id.clone()
            };

            devices.push(DeviceInfo {
                id: id.into(),
                name: name.into(),
                status: status.into(),
            });
        }
    }

    Ok(devices)
}

// Background task that runs ADB port forwarding and listens for companion events
async fn run_companion_listener(
    adb_path: PathBuf,
    device_id: String,
    app_handle: slint::Weak<AppWindow>,
) {
    let adb_str = adb_path.to_string_lossy().to_string();
    
    // Set up adb forward tcp:8888 tcp:8888
    let status = tokio::process::Command::new(&adb_str)
        .arg("-s")
        .arg(&device_id)
        .arg("forward")
        .arg("tcp:8888")
        .arg("tcp:8888")
        .status()
        .await;

    match status {
        Ok(s) if s.success() => {
            println!("ADB port forward set up on 8888");
        }
        _ => {
            let _ = app_handle.upgrade_in_event_loop(|app| {
                app.set_status_message("ADB forward failed. Companion service might not be running.".into());
                app.set_is_status_error(true);
            });
            return;
        }
    }

    // Connect to local port 8888 (which forwards to Android)
    let mut stream = None;
    for _ in 1..=5 {
        match tokio::net::TcpStream::connect("127.0.0.1:8888").await {
            Ok(s) => {
                stream = Some(s);
                break;
            }
            Err(_) => {
                tokio::time::sleep(tokio::time::Duration::from_millis(600)).await;
            }
        }
    }

    let stream = match stream {
        Some(s) => s,
        None => {
            let _ = app_handle.upgrade_in_event_loop(|app| {
                app.set_status_message("Could not reach companion TCP server. Is it started on phone?".into());
                app.set_is_status_error(true);
                app.set_is_companion_connected(false);
            });
            return;
        }
    };

    let _ = app_handle.upgrade_in_event_loop(|app| {
        app.set_is_companion_connected(true);
        app.set_status_message("Connected to Android companion!".into());
        app.set_is_status_error(false);
    });

    let reader = tokio::io::BufReader::new(stream);
    let mut lines = reader.lines();

    while let Ok(Some(line)) = lines.next_line().await {
        if let Ok(json) = serde_json::from_str::<serde_json::Value>(&line) {
            let msg_type = json["type"].as_str().unwrap_or("");
            match msg_type {
                "hello" => {
                    let dev_name = json["device"].as_str().unwrap_or("Android").to_string();
                    let app_handle_clone = app_handle.clone();
                    let _ = app_handle_clone.upgrade_in_event_loop(move |app| {
                        app.set_companion_device_name(dev_name.into());
                    });
                }
                "notification" => {
                    let title = json["title"].as_str().unwrap_or("Notification").to_string();
                    let text = json["text"].as_str().unwrap_or("").to_string();
                    let pkg = json["package"].as_str().unwrap_or("").to_string();

                    // 1. Show standard desktop notification on Linux (KDE Breeze theme compatible)
                    let title_clone = title.clone();
                    let text_clone = text.clone();
                    tokio::spawn(async move {
                        if let Err(e) = notify_rust::Notification::new()
                            .summary(&title_clone)
                            .body(&text_clone)
                            .appname("PhoneControl")
                            .show()
                        {
                            eprintln!("Failed to display system notification: {}", e);
                        }
                    });

                    // 2. Add to Slint application notification history
                    let app_handle_clone = app_handle.clone();
                    let time_str = chrono::Local::now().format("%H:%M:%S").to_string();
                    let _ = app_handle_clone.upgrade_in_event_loop(move |app| {
                        let mut list: Vec<NotificationItem> = app.get_notifications().iter().collect();
                        list.insert(0, NotificationItem {
                            package_name: pkg.into(),
                            title: title.into(),
                            text: text.into(),
                            time: time_str.into(),
                        });
                        if list.len() > 30 {
                            list.truncate(30);
                        }
                        let model = Rc::new(VecModel::from(list));
                        app.set_notifications(ModelRc::from(model));
                    });
                }
                _ => {}
            }
        }
    }

    // Clean up on disconnect
    let _ = app_handle.upgrade_in_event_loop(|app| {
        app.set_is_companion_connected(false);
        app.set_status_message("Companion service disconnected.".into());
    });
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    // 1. Extract embedded binaries
    println!("Extracting bundled binaries...");
    let (adb_path, scrcpy_path, server_path, apk_path) = match extract_binaries() {
        Ok(paths) => paths,
        Err(e) => {
            eprintln!("Initialization error: {}", e);
            std::process::exit(1);
        }
    };
    println!("Binaries extracted successfully.");

    let app = AppWindow::new()?;
    let app_handle = app.as_weak();

    // Shared references to binary paths for callbacks
    let adb_path_shared = Arc::new(adb_path.clone());
    let scrcpy_path_shared = Arc::new(scrcpy_path);
    let server_path_shared = Arc::new(server_path);
    let apk_path_shared = Arc::new(apk_path);

    // Keep track of the active device ID
    let active_device_id = Arc::new(Mutex::new(String::new()));

    // Callback: Refresh Devices
    let adb = adb_path_shared.clone();
    let app_weak = app_handle.clone();
    app.on_refresh_devices(move || {
        let adb_clone = adb.clone();
        let app_weak_clone = app_weak.clone();
        tokio::spawn(async move {
            let _ = app_weak_clone.upgrade_in_event_loop(|app| {
                app.set_status_message("Scanning for devices...".into());
                app.set_is_status_error(false);
            });

            match get_device_list(&adb_clone).await {
                Ok(devices) => {
                    let _ = app_weak_clone.upgrade_in_event_loop(move |app| {
                        let model = Rc::new(VecModel::from(devices));
                        app.set_devices(ModelRc::from(model));
                        app.set_status_message("Scan complete.".into());
                    });
                }
                Err(e) => {
                    let _ = app_weak_clone.upgrade_in_event_loop(move |app| {
                        app.set_status_message(format!("Scan failed: {}", e).into());
                        app.set_is_status_error(true);
                    });
                }
            }
        });
    });

    // Callback: Start Control Screen (scrcpy)
    let adb = adb_path_shared.clone();
    let scrcpy = scrcpy_path_shared.clone();
    let server = server_path_shared.clone();
    let app_weak = app_handle.clone();
    let active_id = active_device_id.clone();
    app.on_start_control(move |device_id| {
        let adb_clone = adb.clone();
        let scrcpy_clone = scrcpy.clone();
        let server_clone = server.clone();
        let device_id_str = device_id.to_string();
        let app_weak_clone = app_weak.clone();
        let active_id_clone = active_id.clone();

        tokio::spawn(async move {
            let mut active = active_id_clone.lock().await;
            *active = device_id_str.clone();

            let _ = app_weak_clone.upgrade_in_event_loop(|app| {
                app.set_status_message("Starting control interface...".into());
                app.set_is_status_error(false);
            });

            // Start scrcpy subprocess
            let mut cmd = tokio::process::Command::new(&*scrcpy_clone);
            cmd.env("ADB", &*adb_clone)
               .env("SCRCPY_SERVER_PATH", &*server_clone)
               .arg("-s")
               .arg(&device_id_str);

            match cmd.spawn() {
                Ok(_) => {
                    let _ = app_weak_clone.upgrade_in_event_loop(|app| {
                        app.set_status_message("Control interface running.".into());
                    });
                    
                    // Also start the companion listener in parallel
                    let adb_for_listener = adb_clone.clone();
                    let app_for_listener = app_weak_clone.clone();
                    tokio::spawn(async move {
                        run_companion_listener((*adb_for_listener).clone(), device_id_str, app_for_listener).await;
                    });
                }
                Err(e) => {
                    let _ = app_weak_clone.upgrade_in_event_loop(move |app| {
                        app.set_status_message(format!("Failed to start interface: {}", e).into());
                        app.set_is_status_error(true);
                    });
                }
            }
        });
    });

    // Callback: Connect Wireless Device
    let adb = adb_path_shared.clone();
    let app_weak = app_handle.clone();
    app.on_connect_wireless(move |ip, port| {
        let adb_clone = adb.clone();
        let ip_str = ip.to_string();
        let port_str = port.to_string();
        let app_weak_clone = app_weak.clone();

        tokio::spawn(async move {
            let _ = app_weak_clone.upgrade_in_event_loop(|app| {
                app.set_status_message("Connecting wirelessly...".into());
                app.set_is_status_error(false);
            });

            let target = format!("{}:{}", ip_str, port_str);
            let output = tokio::process::Command::new(&*adb_clone)
                .arg("connect")
                .arg(&target)
                .output()
                .await;

            match output {
                Ok(out) => {
                    let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
                    let app_weak_refresh = app_weak_clone.clone();
                    let adb_refresh = adb_clone.clone();
                    
                    let _ = app_weak_clone.upgrade_in_event_loop(move |app| {
                        if stdout.contains("connected") {
                            app.set_status_message(format!("Connected to {}", target).into());
                            app.set_is_status_error(false);
                        } else {
                            app.set_status_message(format!("Connection failed: {}", stdout).into());
                            app.set_is_status_error(true);
                        }
                    });

                    // Trigger refresh
                    tokio::spawn(async move {
                        if let Ok(devices) = get_device_list(&adb_refresh).await {
                            let _ = app_weak_refresh.upgrade_in_event_loop(move |app| {
                                let model = Rc::new(VecModel::from(devices));
                                app.set_devices(ModelRc::from(model));
                            });
                        }
                    });
                }
                Err(e) => {
                    let _ = app_weak_clone.upgrade_in_event_loop(move |app| {
                        app.set_status_message(format!("ADB execute error: {}", e).into());
                        app.set_is_status_error(true);
                    });
                }
            }
        });
    });

    // Callback: Install Companion App
    let adb = adb_path_shared.clone();
    let apk = apk_path_shared.clone();
    let app_weak = app_handle.clone();
    app.on_install_companion(move |device_id| {
        let adb_clone = adb.clone();
        let apk_clone = apk.clone();
        let device_id_str = device_id.to_string();
        let app_weak_clone = app_weak.clone();

        tokio::spawn(async move {
            let _ = app_weak_clone.upgrade_in_event_loop(|app| {
                app.set_status_message("Installing companion APK...".into());
                app.set_is_status_error(false);
            });

            let output = tokio::process::Command::new(&*adb_clone)
                .arg("-s")
                .arg(&device_id_str)
                .arg("install")
                .arg("-r")
                .arg(&*apk_clone)
                .output()
                .await;

            match output {
                Ok(out) if out.status.success() => {
                    let _ = app_weak_clone.upgrade_in_event_loop(|app| {
                        app.set_status_message("Companion APK installed successfully!".into());
                    });
                }
                Ok(out) => {
                    let err = String::from_utf8_lossy(&out.stderr).into_owned();
                    let _ = app_weak_clone.upgrade_in_event_loop(move |app| {
                        app.set_status_message(format!("Install failed: {}", err.trim()).into());
                        app.set_is_status_error(true);
                    });
                }
                Err(e) => {
                    let _ = app_weak_clone.upgrade_in_event_loop(move |app| {
                        app.set_status_message(format!("ADB execute error: {}", e).into());
                        app.set_is_status_error(true);
                    });
                }
            }
        });
    });

    // Callback: Send ADB Shell commands (keys / input controls)
    let adb = adb_path_shared.clone();
    let app_weak = app_handle.clone();
    let active_id = active_device_id.clone();
    app.on_send_adb_command(move |_, cmd_key| {
        let adb_clone = adb.clone();
        let cmd_key_str = cmd_key.to_string();
        let app_weak_clone = app_weak.clone();
        let active_id_clone = active_id.clone();

        tokio::spawn(async move {
            let active = active_id_clone.lock().await;
            if active.is_empty() {
                let _ = app_weak_clone.upgrade_in_event_loop(|app| {
                    app.set_status_message("No active device to send command to.".into());
                    app.set_is_status_error(true);
                });
                return;
            }

            let action = match cmd_key_str.as_str() {
                "KEYEVENT_POWER" => "input keyevent 26",
                "KEYEVENT_HOME" => "input keyevent 3",
                "KEYEVENT_BACK" => "input keyevent 4",
                "KEYEVENT_APP_SWITCH" => "input keyevent 187",
                "KEYEVENT_VOLUME_UP" => "input keyevent 24",
                "KEYEVENT_VOLUME_DOWN" => "input keyevent 25",
                "KEYEVENT_VOLUME_MUTE" => "input keyevent 164",
                "KEYEVENT_SLEEP" => "input keyevent 223",
                "KEYEVENT_MEDIA_PREVIOUS" => "input keyevent 88",
                "KEYEVENT_MEDIA_PLAY_PAUSE" => "input keyevent 85",
                "KEYEVENT_MEDIA_NEXT" => "input keyevent 87",
                other => other,
            };

            let _ = tokio::process::Command::new(&*adb_clone)
                .arg("-s")
                .arg(&*active)
                .arg("shell")
                .arg(action)
                .status()
                .await;
        });
    });

    // Callback: Push File via ADB
    let adb = adb_path_shared.clone();
    let app_weak = app_handle.clone();
    let active_id = active_device_id.clone();
    app.on_push_file(move |_, local, remote| {
        let adb_clone = adb.clone();
        let local_str = local.to_string();
        let remote_str = remote.to_string();
        let app_weak_clone = app_weak.clone();
        let active_id_clone = active_id.clone();

        tokio::spawn(async move {
            let active = active_id_clone.lock().await;
            if active.is_empty() {
                let _ = app_weak_clone.upgrade_in_event_loop(|app| {
                    app.set_status_message("No active device selected.".into());
                    app.set_is_status_error(true);
                });
                return;
            }

            let _ = app_weak_clone.upgrade_in_event_loop(|app| {
                app.set_status_message("Pushing file...".into());
                app.set_is_status_error(false);
            });

            let output = tokio::process::Command::new(&*adb_clone)
                .arg("-s")
                .arg(&*active)
                .arg("push")
                .arg(&local_str)
                .arg(&remote_str)
                .output()
                .await;

            match output {
                Ok(out) if out.status.success() => {
                    let _ = app_weak_clone.upgrade_in_event_loop(|app| {
                        app.set_status_message("File pushed successfully!".into());
                    });
                }
                Ok(out) => {
                    let err = String::from_utf8_lossy(&out.stderr).into_owned();
                    let _ = app_weak_clone.upgrade_in_event_loop(move |app| {
                        app.set_status_message(format!("Push failed: {}", err.trim()).into());
                        app.set_is_status_error(true);
                    });
                }
                Err(e) => {
                    let _ = app_weak_clone.upgrade_in_event_loop(move |app| {
                        app.set_status_message(format!("ADB execute error: {}", e).into());
                        app.set_is_status_error(true);
                    });
                }
            }
        });
    });

    // Trigger initial device scan
    println!("Scanning for devices on startup...");
    let initial_adb = adb_path_shared.clone();
    let initial_weak = app_handle.clone();
    tokio::spawn(async move {
        if let Ok(devices) = get_device_list(&initial_adb).await {
            let _ = initial_weak.upgrade_in_event_loop(move |app| {
                let model = Rc::new(VecModel::from(devices));
                app.set_devices(ModelRc::from(model));
                app.set_status_message("Scan complete. Ready.".into());
            });
        }
    });

    println!("Starting GUI event loop.");
    app.run()?;
    Ok(())
}
