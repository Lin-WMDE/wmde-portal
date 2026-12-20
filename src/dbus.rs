//! The portal's connection to the session bus, kept apart from the iced app.
//!
//! Settings and Screenshot need no window, so they are served from the start, on a runtime
//! of their own, and keep answering where iced cannot run. The interfaces that open dialogs
//! or capture the screen join from the iced side once it has its wayland connection, and the
//! bus name is taken after them, so a D-Bus activation does not see a half-served portal.

use std::any::Any;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use cosmic::cosmic_theme::{Theme, ThemeMode};
use futures::StreamExt;
use zbus::fdo;

use crate::screenshot::Screenshot;
use crate::{
    ACCENT_COLOR_KEY, APPEARANCE_NAMESPACE, COLOR_SCHEME_KEY, CONTRAST_KEY, DBUS_NAME, DBUS_PATH,
    GNOME_DESKTOP_INTERFACE_NAMESPACE, Settings, gnome_interface,
};

/// How long the iced side gets to add its interfaces before the name is taken without them.
const WINDOWS_GRACE: Duration = Duration::from_secs(10);

/// How long a portal started without a wayland display stays up. Exiting lets the next call
/// activate a fresh one, which gets the session's wayland display once the session has
/// imported it; staying would hold the name without dialogs or capture for good.
const WITHOUT_WINDOWS_FOR: Duration = Duration::from_secs(30);

static RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
static CONNECTION: OnceLock<zbus::Connection> = OnceLock::new();
static NAME_REQUESTED: AtomicBool = AtomicBool::new(false);

/// Connects to the session bus and serves Settings and Screenshot, without the bus name yet.
pub fn start() -> anyhow::Result<()> {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .thread_name("portal-dbus")
        .enable_all()
        .build()?;
    let connection = runtime.block_on(async {
        // `Settings::new` runs gsettings for the font sizes.
        let settings = tokio::task::spawn_blocking(Settings::new).await?;
        let connection = zbus::connection::Builder::session()
            .serve_at(DBUS_PATH, Screenshot)
            .serve_at(DBUS_PATH, settings)
            .build()
            .await?;
        anyhow::Ok(connection)
    })?;
    runtime.spawn(exit_on_name_lost(connection.clone()));
    runtime.spawn(watch_settings(connection.clone()));
    runtime.spawn(async {
        tokio::time::sleep(WINDOWS_GRACE).await;
        request_name().await;
    });
    _ = CONNECTION.set(connection);
    _ = RUNTIME.set(runtime);
    Ok(())
}

/// The connection the iced side adds its interfaces to. `start` has run before iced.
pub fn connection() -> &'static zbus::Connection {
    CONNECTION
        .get()
        .expect("the session bus connection is made before the app starts")
}

/// Takes the portal's bus name; later calls do nothing.
pub async fn request_name() {
    if NAME_REQUESTED.swap(true, Ordering::SeqCst) {
        return;
    }
    if let Err(err) = connection().request_name(DBUS_NAME).await {
        tracing::error!(?err, "Cannot take the bus name '{}'", DBUS_NAME);
    }
}

/// Serves Settings and Screenshot alone for `WITHOUT_WINDOWS_FOR`, for a start without a
/// wayland display, where the iced app cannot run.
pub fn serve_without_windows() {
    let runtime = RUNTIME.get().expect("`start` made the runtime");
    runtime.block_on(async {
        request_name().await;
        tokio::time::sleep(WITHOUT_WINDOWS_FOR).await;
    });
}

async fn exit_on_name_lost(connection: zbus::Connection) {
    let lost = async {
        let dbus = fdo::DBusProxy::new(&connection).await?;
        let mut stream = dbus.receive_name_lost().await?;
        while let Some(signal) = stream.next().await {
            if signal.args().is_ok_and(|args| args.name == DBUS_NAME) {
                return zbus::Result::Ok(true);
            }
        }
        Ok(false)
    };
    match lost.await {
        Ok(true) => {
            tracing::warn!("'{}' name on bus lost. Exiting.", DBUS_NAME);
            std::process::exit(0);
        }
        Ok(false) => {}
        Err(err) => tracing::warn!(?err, "Cannot watch for the loss of the bus name"),
    }
}

/// Keeps Settings in step with the theme and the compositor's cursor keys, signalling each
/// value that changes.
async fn watch_settings(connection: zbus::Connection) {
    let (tx, mut rx) = tokio::sync::mpsc::channel::<()>(1);
    // The watchers report on threads of their own; a full channel already holds a refresh.
    let mut watchers: Vec<Box<dyn Any + Send>> = Vec::new();
    for (name, config) in [
        ("theme mode", ThemeMode::config()),
        ("dark theme", Theme::dark_config()),
        ("light theme", Theme::light_config()),
    ] {
        let tx = tx.clone();
        match config.and_then(|config| {
            config.watch(move |_, _| {
                _ = tx.try_send(());
            })
        }) {
            Ok(watcher) => watchers.push(Box::new(watcher)),
            Err(err) => tracing::warn!(?err, "Cannot watch the {}", name),
        }
    }
    let cursor_tx = tx.clone();
    match gnome_interface::Cursor::watch(move |_| {
        _ = cursor_tx.try_send(());
    }) {
        Ok(watcher) => watchers.push(watcher),
        Err(err) => tracing::warn!(?err, "Cannot watch the compositor's cursor keys"),
    }
    drop(tx);

    while rx.recv().await.is_some() {
        if let Err(err) = refresh(&connection).await {
            tracing::warn!(?err, "Cannot update the Settings portal");
        }
    }
}

async fn refresh(connection: &zbus::Connection) -> anyhow::Result<()> {
    let fresh = tokio::task::spawn_blocking(Settings::new).await?;
    let iface_ref = connection
        .object_server()
        .interface::<_, Settings>(DBUS_PATH)
        .await?;
    let mut iface = iface_ref.get_mut().await;
    let emitter = iface_ref.signal_emitter();

    if iface.color_scheme != fresh.color_scheme {
        iface.color_scheme = fresh.color_scheme;
        iface
            .setting_changed(
                emitter,
                APPEARANCE_NAMESPACE,
                COLOR_SCHEME_KEY,
                zbus::Variant::from(iface.color_scheme as u32),
            )
            .await?;
    }
    if iface.contrast != fresh.contrast {
        iface.contrast = fresh.contrast;
        iface
            .setting_changed(
                emitter,
                APPEARANCE_NAMESPACE,
                CONTRAST_KEY,
                zbus::Variant::from(iface.contrast as u32),
            )
            .await?;
    }
    if iface.accent != fresh.accent {
        iface.accent = fresh.accent;
        iface
            .setting_changed(
                emitter,
                APPEARANCE_NAMESPACE,
                ACCENT_COLOR_KEY,
                zbus::Array::from(
                    [iface.accent.red, iface.accent.green, iface.accent.blue].as_slice(),
                )
                .into(),
            )
            .await?;
    }

    let old = iface.look.entries();
    iface.look = fresh.look;
    let new = iface.look.entries();
    emit_changed(&iface, emitter, &old, &new).await?;

    let old = iface.cursor.entries();
    iface.cursor = fresh.cursor;
    let new = iface.cursor.entries();
    emit_changed(&iface, emitter, &old, &new).await?;
    Ok(())
}

/// `SettingChanged` for each org.gnome.desktop.interface key whose value differs.
async fn emit_changed(
    iface: &Settings,
    emitter: &zbus::object_server::SignalEmitter<'_>,
    old: &[(&'static str, gnome_interface::Value)],
    new: &[(&'static str, gnome_interface::Value)],
) -> zbus::Result<()> {
    for ((key, old), (_, new)) in old.iter().zip(new) {
        if old != new {
            iface
                .setting_changed(
                    emitter,
                    GNOME_DESKTOP_INTERFACE_NAMESPACE,
                    key,
                    new.variant(),
                )
                .await?;
        }
    }
    Ok(())
}
