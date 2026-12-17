// contains the subscription which sends portal events and response channels to iced.

use std::hash::Hash;

use cosmic::cosmic_theme::palette::Srgba;
use cosmic::iced::Subscription;
use futures::{SinkExt, StreamExt, future};
use tokio::sync::mpsc::Receiver;
use zbus::{Connection, fdo};

use crate::access::Access;
use crate::file_chooser::FileChooser;
use crate::remote_desktop::RemoteDesktop;
use crate::screencast::ScreenCast;
use crate::screenshot::Screenshot;
use crate::{
    ACCENT_COLOR_KEY, APPEARANCE_NAMESPACE, COLOR_SCHEME_KEY, CONTRAST_KEY, ColorScheme, Contrast,
    DBUS_NAME, DBUS_PATH, GNOME_DESKTOP_INTERFACE_NAMESPACE, Settings, gnome_interface, wayland,
};

#[derive(Clone, Debug)]
pub enum Event {
    Access(crate::access::AccessDialogArgs),
    // WMDE: the frontend closed an Access request; the handle names its dialog.
    CancelAccess(zbus::ObjectPath<'static>),
    FileChooser(crate::file_chooser::Args),
    Screencast(crate::screencast_dialog::Args),
    CancelScreencast(zbus::ObjectPath<'static>),
    // WMDE: the frontend closed a FileChooser request; the handle names its dialog.
    CancelFileChooser(zbus::ObjectPath<'static>),
    RemoteDesktop(crate::remote_desktop_dialog::Args),
    CancelRemoteDesktop(zbus::ObjectPath<'static>),
    Accent(Srgba),
    IsDark(bool),
    HighContrast(bool),
    // WMDE: fresh org.gnome.desktop.interface values; only the keys that differ are signalled.
    InterfaceLook(gnome_interface::Look),
    InterfaceCursor(gnome_interface::Cursor),
    Init(tokio::sync::mpsc::Sender<Event>),
    NameLost,
}

pub enum State {
    Init,
    // WMDE: the third field keeps the watcher of the compositor's cursor keys alive; it is
    // held, never read.
    Waiting(
        Connection,
        Receiver<Event>,
        #[allow(dead_code)] Option<Box<dyn std::any::Any + Send>>,
    ),
}

pub(crate) fn portal_subscription(
    helper: wayland::WaylandHelper,
) -> cosmic::iced::Subscription<Event> {
    struct Wrapper {
        helper: wayland::WaylandHelper,
    }
    impl Hash for Wrapper {
        fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
            std::any::TypeId::of::<wayland::WaylandHelper>().hash(state);
        }
    }
    Subscription::batch([Subscription::run_with(
        Wrapper { helper },
        |Wrapper { helper }| {
            let helper = helper.clone();
            cosmic::iced::stream::channel(10, |mut output| async move {
                let mut state = State::Init;
                loop {
                    if let Err(err) = process_changes(&mut state, &mut output, &helper).await {
                        tracing::debug!("Portal Subscription Error: {:?}", err);
                        future::pending::<()>().await;
                    }
                }
            })
        },
    )])
}

pub(crate) async fn process_changes(
    state: &mut State,
    output: &mut futures::channel::mpsc::Sender<Event>,
    wayland_helper: &wayland::WaylandHelper,
) -> anyhow::Result<()> {
    match state {
        State::Init => {
            let (tx, rx) = tokio::sync::mpsc::channel(10);

            // WMDE: `Settings::new` runs gsettings for the font sizes.
            let settings = tokio::task::spawn_blocking(Settings::new).await?;
            let cursor_tx = tx.clone();
            // The watcher calls back on its own thread, outside the runtime.
            let cursor_watch = gnome_interface::Cursor::watch(move |cursor| {
                _ = cursor_tx.blocking_send(Event::InterfaceCursor(cursor));
            })
            .inspect_err(|err| tracing::warn!(?err, "Cannot watch the compositor's cursor keys"))
            .ok();

            let connection = zbus::connection::Builder::session()
                .serve_at(DBUS_PATH, Access::new(wayland_helper.clone(), tx.clone()))
                .serve_at(DBUS_PATH, FileChooser::new(tx.clone()))
                .serve_at(
                    DBUS_PATH,
                    RemoteDesktop::new(wayland_helper.clone(), tx.clone()),
                )
                .serve_at(DBUS_PATH, Screenshot)
                .serve_at(
                    DBUS_PATH,
                    ScreenCast::new(wayland_helper.clone(), tx.clone()),
                )
                .serve_at(DBUS_PATH, settings)
                .build()
                .await?;

            // Create name lost stream before requesting name
            let dbus = fdo::DBusProxy::new(&connection).await?;
            tokio::spawn(name_lost_task(
                dbus.receive_name_lost().await?,
                output.clone(),
            ));

            connection.request_name(DBUS_NAME).await?;

            _ = output.send(Event::Init(tx)).await;
            *state = State::Waiting(connection, rx, cursor_watch);
        }
        State::Waiting(conn, rx, _) => {
            while let Some(event) = rx.recv().await {
                match event {
                    Event::Access(args) => {
                        if let Err(err) = output.send(Event::Access(args)).await {
                            tracing::error!("Error sending access event: {:?}", err);
                        };
                    }
                    Event::CancelAccess(handle) => {
                        if let Err(err) = output.send(Event::CancelAccess(handle)).await {
                            tracing::error!("Error sending access cancel: {:?}", err);
                        };
                    }
                    Event::FileChooser(args) => {
                        if let Err(err) = output.send(Event::FileChooser(args)).await {
                            tracing::error!("Error sending access event: {:?}", err);
                        };
                    }
                    Event::CancelFileChooser(handle) => {
                        if let Err(err) = output.send(Event::CancelFileChooser(handle)).await {
                            tracing::error!("Error sending file chooser cancel: {:?}", err);
                        };
                    }
                    Event::Screencast(args) => {
                        if let Err(err) = output.send(Event::Screencast(args)).await {
                            tracing::error!("Error sending screencast event: {:?}", err);
                        };
                    }
                    Event::CancelScreencast(handle) => {
                        if let Err(err) = output.send(Event::CancelScreencast(handle)).await {
                            tracing::error!("Error sending screencast cancel: {:?}", err);
                        };
                    }
                    Event::RemoteDesktop(args) => {
                        if let Err(err) = output.send(Event::RemoteDesktop(args)).await {
                            tracing::error!("Error sending remote desktop event: {:?}", err);
                        };
                    }
                    Event::CancelRemoteDesktop(handle) => {
                        if let Err(err) = output.send(Event::CancelRemoteDesktop(handle)).await {
                            tracing::error!("Error sending remote desktop cancel: {:?}", err);
                        };
                    }
                    Event::Accent(a) => {
                        let object_server = conn.object_server();
                        let iface_ref = object_server.interface::<_, Settings>(DBUS_PATH).await?;
                        let mut iface = iface_ref.get_mut().await;
                        iface.accent = a.into_format();
                        iface
                            .setting_changed(
                                iface_ref.signal_emitter(),
                                APPEARANCE_NAMESPACE,
                                ACCENT_COLOR_KEY,
                                zbus::Array::from(
                                    [iface.accent.red, iface.accent.green, iface.accent.blue]
                                        .as_slice(),
                                )
                                .into(),
                            )
                            .await?;
                    }
                    Event::IsDark(is_dark) => {
                        let object_server = conn.object_server();
                        let iface_ref = object_server.interface::<_, Settings>(DBUS_PATH).await?;
                        let mut iface = iface_ref.get_mut().await;
                        iface.color_scheme = if is_dark {
                            ColorScheme::PreferDark
                        } else {
                            ColorScheme::PreferLight
                        };
                        iface
                            .setting_changed(
                                iface_ref.signal_emitter(),
                                APPEARANCE_NAMESPACE,
                                COLOR_SCHEME_KEY,
                                zbus::Variant::from(iface.color_scheme as u32),
                            )
                            .await?;
                    }
                    Event::HighContrast(is_high_contrast) => {
                        let object_server = conn.object_server();
                        let iface_ref = object_server.interface::<_, Settings>(DBUS_PATH).await?;
                        let mut iface = iface_ref.get_mut().await;
                        iface.contrast = if is_high_contrast {
                            Contrast::High
                        } else {
                            Contrast::NoPreference
                        };

                        iface
                            .setting_changed(
                                iface_ref.signal_emitter(),
                                APPEARANCE_NAMESPACE,
                                CONTRAST_KEY,
                                zbus::Variant::from(iface.contrast as u32),
                            )
                            .await?;
                    }
                    Event::InterfaceLook(look) => {
                        let object_server = conn.object_server();
                        let iface_ref = object_server.interface::<_, Settings>(DBUS_PATH).await?;
                        let mut iface = iface_ref.get_mut().await;
                        let old = iface.look.entries();
                        iface.look = look;
                        let new = iface.look.entries();
                        emit_changed(&iface, iface_ref.signal_emitter(), &old, &new).await?;
                    }
                    Event::InterfaceCursor(cursor) => {
                        let object_server = conn.object_server();
                        let iface_ref = object_server.interface::<_, Settings>(DBUS_PATH).await?;
                        let mut iface = iface_ref.get_mut().await;
                        let old = iface.cursor.entries();
                        iface.cursor = cursor;
                        let new = iface.cursor.entries();
                        emit_changed(&iface, iface_ref.signal_emitter(), &old, &new).await?;
                    }
                    Event::Init(_) => {}
                    Event::NameLost => {}
                }
            }
        }
    };
    Ok(())
}

/// WMDE: `SettingChanged` for each org.gnome.desktop.interface key whose value differs.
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

async fn name_lost_task(
    mut name_lost_stream: fdo::NameLostStream,
    mut output: futures::channel::mpsc::Sender<Event>,
) {
    while let Some(name_lost) = name_lost_stream.next().await {
        let Ok(args) = name_lost.args() else {
            return;
        };
        if args.name == DBUS_NAME {
            let _ = output.send(Event::NameLost).await;
        }
    }
}
