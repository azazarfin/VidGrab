//! macOS application bundle integration. macOS Applications owns installed `.app` files.
use super::*;

#[derive(Clone, Debug, Serialize)]
pub struct Status {
    pub kind: &'static str,
    pub installed: bool,
    pub app: PathBuf,
    pub shortcut: Option<PathBuf>,
}

pub fn status(layout: &Layout, dirs: &UserDirs, _is_image: bool) -> io::Result<Status> {
    validate_dirs(dirs)?;
    let in_applications = layout
        .app
        .to_str()
        .is_some_and(|p| p.starts_with("/Applications/") || p.contains("/Applications/"));
    Ok(Status {
        kind: "macos",
        installed: in_applications,
        app: layout.app.clone(),
        shortcut: None,
    })
}

pub fn preferred_layout(layout: &Layout, _dirs: &UserDirs, _is_image: bool) -> Layout {
    layout.clone()
}

pub fn install(
    _layout: &Layout,
    _dirs: &UserDirs,
    _is_image: bool,
    _icon: &[u8],
) -> io::Result<Layout> {
    Err(invalid_data(
        "Drag VidGrab.app into Applications to install VidGrab on macOS",
    ))
}

pub fn check_removal(dirs: &UserDirs, _is_image: bool) -> io::Result<()> {
    check_bridge(dirs)?;
    connection_enabled(&dirs.connection_path())?;
    owned_registrations(dirs)?;
    Ok(())
}

pub fn remove(_dirs: &UserDirs) -> io::Result<()> {
    Err(invalid_data(
        "Move VidGrab.app from Applications to the Trash to uninstall VidGrab",
    ))
}
