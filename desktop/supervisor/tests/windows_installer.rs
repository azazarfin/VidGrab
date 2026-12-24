#![cfg(windows)]
use sha2::{Digest, Sha256};
use std::io::Write;
use std::path::PathBuf;
use vidgrab_supervisor::installation::{application, Layout, UserDirs};

struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        let mut nonce = [0; 8];
        getrandom::fill(&mut nonce).unwrap();
        let root = std::env::temp_dir().join(format!(
            "vidgrab installer বাংলা {:x}",
            u64::from_ne_bytes(nonce)
        ));
        vidgrab_supervisor::windows::private_directory(&root).unwrap();
        Self(root)
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn package(root: &Fixture) -> (Layout, UserDirs) {
    let package = root.0.join("owned package");
    for relative in ["", "engine", "engine/_internal", "engine/_internal/tools"] {
        vidgrab_supervisor::windows::private_directory(&package.join(relative)).unwrap();
    }
    for name in [
        "vidgrab-desktop.exe",
        "vidgrab-native-host.exe",
        "engine/vidgrab-engine.exe",
        "uninstall.exe",
        "engine/_internal/tools/manifest.json",
    ] {
        vidgrab_supervisor::windows::create_private_file(&package.join(name))
            .unwrap()
            .write_all(name.as_bytes())
            .unwrap();
    }
    let layout = Layout {
        app: package.join("vidgrab-desktop.exe"),
        native: package.join("vidgrab-native-host.exe"),
        engine: package.join("engine/vidgrab-engine.exe"),
    };
    let dirs = UserDirs {
        home: root.0.join("home"),
        data_home: root.0.join("local"),
        config_home: root.0.join("local"),
    };
    let receipt_dir = dirs.data_home.join("vidgrab-p02/application");
    vidgrab_supervisor::windows::private_directory(&receipt_dir).unwrap();
    let files = [
        "vidgrab-desktop.exe",
        "vidgrab-native-host.exe",
        "engine/vidgrab-engine.exe",
        "uninstall.exe",
        "engine/_internal/tools/manifest.json",
    ]
    .into_iter()
    .map(|name| (name, format!("{:x}", Sha256::digest(name.as_bytes()))))
    .collect::<std::collections::BTreeMap<_, _>>();
    vidgrab_supervisor::windows::create_private_file(&receipt_dir.join("windows-installation.json")).unwrap().write_all(&serde_json::to_vec(&serde_json::json!({"installation_version":1,"root":package,"files":files,"directories":["engine","engine/_internal","engine/_internal/tools"]})).unwrap()).unwrap();
    (layout, dirs)
}

#[test]
fn uninstall_refuses_changed_missing_or_additional_files_and_preserves_connection() {
    for change in ["changed", "missing", "additional", "receipt"] {
        let root = Fixture::new();
        let (layout, dirs) = package(&root);
        match change {
            "changed" => std::fs::write(&layout.native, b"changed native host").unwrap(),
            "missing" => std::fs::remove_file(&layout.engine).unwrap(),
            "additional" => std::fs::write(
                layout.app.parent().unwrap().join("personal.txt"),
                b"preserve me",
            )
            .unwrap(),
            _ => std::fs::write(
                dirs.data_home
                    .join("vidgrab-p02/application/windows-installation.json"),
                b"{}",
            )
            .unwrap(),
        }
        assert!(
            application::prepare_uninstall(&layout, &dirs).is_err(),
            "Accepted {change} package"
        );
        assert!(
            !dirs.bridge_dir().exists(),
            "Changed registration for {change}"
        );
        assert!(layout.app.exists());
    }
}

#[test]
fn uninstall_refuses_a_nested_junction_before_changing_connection() {
    let root = Fixture::new();
    let (layout, dirs) = package(&root);
    let target = root.0.join("unrelated files");
    std::fs::create_dir(&target).unwrap();
    std::fs::write(target.join("personal.txt"), b"preserve me").unwrap();
    let link = layout.app.parent().unwrap().join("foreign directory");
    assert!(std::process::Command::new("cmd.exe")
        .args(["/d", "/c", "mklink", "/J"])
        .arg(&link)
        .arg(&target)
        .output()
        .unwrap()
        .status
        .success());
    let refused = application::prepare_uninstall(&layout, &dirs).is_err();
    std::fs::remove_dir(&link).unwrap();
    assert!(refused, "Accepted an installed junction");
    assert!(!dirs.bridge_dir().exists());
    assert_eq!(
        std::fs::read(target.join("personal.txt")).unwrap(),
        b"preserve me"
    );
}

#[test]
fn trusted_checker_records_exact_bytes_and_accepts_an_empty_unicode_destination() {
    let root = Fixture::new();
    let (layout, dirs) = package(&root);
    let package = layout.app.parent().unwrap();
    let before = std::fs::read(&layout.app).unwrap();
    application::verify_installation(package, &dirs).unwrap();
    application::record_installation(package, &dirs).unwrap();
    application::verify_installation(package, &dirs).unwrap();
    assert_eq!(std::fs::read(&layout.app).unwrap(), before);
    std::fs::write(
        layout.app.parent().unwrap().join("personal.txt"),
        b"preserve me",
    )
    .unwrap();
    assert!(application::prepare_install(package, &dirs).is_err());
    assert!(!dirs.bridge_dir().exists());
    std::fs::remove_dir_all(package).unwrap();
    let destination = root.0.join("new installation বাংলা");
    application::prepare_install(&destination, &dirs).unwrap();
    assert!(!destination.exists());
    assert!(!dirs.bridge_dir().exists());
}

#[test]
fn a_receipt_writable_by_other_users_cannot_authorize_maintenance() {
    let root = Fixture::new();
    let (layout, dirs) = package(&root);
    let receipt = dirs
        .data_home
        .join("vidgrab-p02/application/windows-installation.json");
    assert!(std::process::Command::new("icacls.exe")
        .arg(&receipt)
        .args(["/grant", "*S-1-1-0:W"])
        .output()
        .unwrap()
        .status
        .success());
    assert!(
        application::verify_installation(layout.app.parent().unwrap(), &dirs).is_err(),
        "A public receipt must not establish package ownership"
    );
    assert!(!dirs.bridge_dir().exists());
}

#[test]
fn a_second_destination_cannot_orphan_the_receipt_package() {
    let root = Fixture::new();
    let (layout, dirs) = package(&root);
    let destination = root.0.join("second installation বাংলা");
    assert!(
        application::prepare_install(&destination, &dirs).is_err(),
        "Remove the current package before selecting another folder"
    );
    assert!(!destination.exists());
    assert!(layout.app.exists());
    assert!(!dirs.bridge_dir().exists());
}

#[test]
fn uninstall_refuses_an_unowned_package_before_changing_browser_connection() {
    let root = Fixture::new();
    let package = root.0.join("foreign package");
    vidgrab_supervisor::windows::private_directory(&package).unwrap();
    vidgrab_supervisor::windows::private_directory(&package.join("engine")).unwrap();
    for name in [
        "vidgrab-desktop.exe",
        "vidgrab-native-host.exe",
        "engine/vidgrab-engine.exe",
    ] {
        vidgrab_supervisor::windows::create_private_file(&package.join(name))
            .unwrap()
            .write_all(b"foreign bytes")
            .unwrap();
    }
    let layout = Layout {
        app: package.join("vidgrab-desktop.exe"),
        native: package.join("vidgrab-native-host.exe"),
        engine: package.join("engine/vidgrab-engine.exe"),
    };
    let dirs = UserDirs {
        home: root.0.join("home"),
        data_home: root.0.join("local"),
        config_home: root.0.join("local"),
    };
    assert!(
        application::prepare_uninstall(&layout, &dirs).is_err(),
        "An unowned destination must be refused before touching registration"
    );
    assert!(!dirs.bridge_dir().exists());
    assert_eq!(std::fs::read(&layout.app).unwrap(), b"foreign bytes");
}

#[test]
fn installer_record_accepts_default_fs_created_files_in_elevated_session() {
    let root = Fixture::new();
    let package = root.0.join("nsis extracted package");
    let dirs = UserDirs {
        home: root.0.join("home"),
        data_home: root.0.join("local"),
        config_home: root.0.join("local"),
    };
    application::prepare_install(&package, &dirs).unwrap();
    // Mirror NSIS File extraction using default Win32 file security (which sets
    // Owner = BUILTIN\Administrators in elevated sessions rather than TokenUser).
    for relative in ["", "engine", "engine/_internal", "engine/_internal/tools"] {
        std::fs::create_dir_all(package.join(relative)).unwrap();
    }
    for name in [
        "vidgrab-desktop.exe",
        "vidgrab-native-host.exe",
        "engine/vidgrab-engine.exe",
        "uninstall.exe",
        "engine/_internal/tools/manifest.json",
    ] {
        std::fs::write(package.join(name), name.as_bytes()).unwrap();
    }
    application::record_installation(&package, &dirs).unwrap();
    application::verify_installation(&package, &dirs).unwrap();
    application::prepare_install(&package, &dirs).unwrap();
    let layout = application::installer_layout(&package);
    application::prepare_uninstall(&layout, &dirs).unwrap();
}

#[test]
fn prepare_install_auto_cleans_broken_aborted_vidgrab_install_and_legacy_p02() {
    let root = Fixture::new();
    let programs = root.0.join("Programs");
    let legacy_p02 = programs.join("VidGrab-P02");
    let target = programs.join("VidGrab");
    let dirs = UserDirs {
        home: root.0.join("home"),
        data_home: root.0.join("local"),
        config_home: root.0.join("local"),
    };

    // Simulate a leftover aborted VidGrab-P02 install (no receipt) AND partial broken files
    // in the new VidGrab folder (plus a corrupt receipt file).
    for dir in [&legacy_p02, &target] {
        std::fs::create_dir_all(dir.join("engine/_internal/tools")).unwrap();
        std::fs::create_dir_all(dir.join("extension")).unwrap();
        std::fs::create_dir_all(dir.join("notices")).unwrap();
        std::fs::write(dir.join("vidgrab-desktop.exe"), b"old broken exe").unwrap();
        std::fs::write(dir.join("vidgrab-native-host.exe"), b"old broken host").unwrap();
        std::fs::write(dir.join("uninstall.exe"), b"old broken uninst").unwrap();
        std::fs::write(dir.join("engine/vidgrab-engine.exe"), b"old engine").unwrap();
    }
    let receipt_dir = dirs.data_home.join("vidgrab-p02/application");
    vidgrab_supervisor::windows::private_directory(&receipt_dir).unwrap();
    vidgrab_supervisor::windows::create_private_file(&receipt_dir.join("windows-installation.json"))
        .unwrap()
        .write_all(b"{corrupt")
        .unwrap();

    // Destination check & prepare_install must auto-clean both the legacy VidGrab-P02 folder
    // and the broken files inside VidGrab without requiring manual deletion.
    application::verify_destination(&target, &dirs).unwrap();
    application::prepare_install(&target, &dirs).unwrap();
    assert!(!legacy_p02.exists(), "Legacy VidGrab-P02 folder should be auto-removed");
    assert!(
        std::fs::read_dir(&target).unwrap().next().is_none(),
        "Broken files inside VidGrab should be auto-cleaned before extraction"
    );

    // Fresh extraction & record_installation must now succeed cleanly.
    std::fs::create_dir_all(target.join("engine/_internal/tools")).unwrap();
    for name in [
        "vidgrab-desktop.exe",
        "vidgrab-native-host.exe",
        "engine/vidgrab-engine.exe",
        "uninstall.exe",
        "engine/_internal/tools/manifest.json",
    ] {
        std::fs::write(target.join(name), name.as_bytes()).unwrap();
    }
    application::record_installation(&target, &dirs).unwrap();
    application::verify_installation(&target, &dirs).unwrap();
}
