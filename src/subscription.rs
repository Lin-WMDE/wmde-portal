// contains the subscription which sends portal events and response channels to iced.

use std::hash::Hash;

use cosmic::iced::Subscription;
use futures::{SinkExt, future};
use tokio::sync::mpsc::Receiver;

use crate::access::Access;
use crate::file_chooser::FileChooser;
use crate::remote_desktop::RemoteDesktop;
use crate::screencast::ScreenCast;
use crate::{DBUS_PATH, wayland};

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
    Init(tokio::sync::mpsc::Sender<Event>),
}

pub enum State {
    Init,
    Waiting(Receiver<Event>),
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
                        tracing::error!("Portal Subscription Error: {:?}", err);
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

            // WMDE: Settings and Screenshot are served from `main` already (`crate::dbus`);
            // the interfaces that need windows or wayland join the same connection here.
            let server = crate::dbus::connection().object_server();
            server
                .at(DBUS_PATH, Access::new(wayland_helper.clone(), tx.clone()))
                .await?;
            server.at(DBUS_PATH, FileChooser::new(tx.clone())).await?;
            server
                .at(
                    DBUS_PATH,
                    RemoteDesktop::new(wayland_helper.clone(), tx.clone()),
                )
                .await?;
            server
                .at(
                    DBUS_PATH,
                    ScreenCast::new(wayland_helper.clone(), tx.clone()),
                )
                .await?;
            crate::dbus::request_name().await;

            _ = output.send(Event::Init(tx)).await;
            *state = State::Waiting(rx);
        }
        State::Waiting(rx) => {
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
                    Event::Init(_) => {}
                }
            }
        }
    };
    Ok(())
}
