use crate::{
    access, file_chooser, remote_desktop_dialog, screencast_dialog,
    subscription,
};
use cosmic::iced::core::event::wayland::OutputEvent;
use cosmic::iced::platform_specific::shell::commands::layer_surface::get_layer_surface;
use cosmic::iced::runtime::platform_specific::wayland::layer_surface::{
    IcedMargin, SctkLayerSurfaceSettings,
};
use cosmic::iced::{Event, Length, Limits, Subscription, event, window};
use cosmic::{Task, app, widget};
use cosmic_client_toolkit::sctk::shell::wlr_layer;
use std::collections::HashMap;
use wayland_client::protocol::wl_output::WlOutput;
use wayland_client::{Connection, Proxy};

pub(crate) fn run() -> cosmic::iced::Result {
    let settings = cosmic::app::Settings::default()
        .no_main_window(true)
        .exit_on_close(false);
    cosmic::app::run::<CosmicPortal>(settings, ())
}

// run iced app with no main surface
pub struct CosmicPortal {
    pub core: app::Core,
    pub tx: Option<tokio::sync::mpsc::Sender<subscription::Event>>,

    pub access_args: Option<access::AccessDialogArgs>,

    pub file_choosers: HashMap<window::Id, (file_chooser::Args, file_chooser::Dialog)>,

    pub screencast_args: Option<screencast_dialog::Args>,
    pub screencast_tab_model:
        widget::segmented_button::Model<widget::segmented_button::SingleSelect>,
    pub remote_desktop_args: Option<remote_desktop_dialog::Args>,
    pub wayland_helper: Option<crate::wayland::WaylandHelper>,

    pub dummy_id: window::Id,
}


#[derive(Debug, Clone)]
pub enum Msg {
    Access(access::Msg),
    FileChooser(window::Id, file_chooser::Msg),
    Screencast(screencast_dialog::Msg),
    RemoteDesktop(remote_desktop_dialog::Msg),
    Portal(subscription::Event),
    Output(OutputEvent, WlOutput),
    /// A layer surface was closed by the compositor (e.g. output disconnected)
    LayerClosed(window::Id),
}

impl cosmic::Application for CosmicPortal {
    type Executor = cosmic::executor::Default;

    type Flags = ();

    type Message = Msg;

    const APP_ID: &'static str = "org.freedesktop.portal.desktop.wmde";

    fn core(&self) -> &app::Core {
        &self.core
    }

    fn core_mut(&mut self) -> &mut app::Core {
        &mut self.core
    }

    fn init(
        mut core: app::Core,
        _flags: (),
    ) -> (Self, cosmic::iced::Task<cosmic::Action<Self::Message>>) {
        core.set_app_type(cosmic::core::AppType::System);
        let dummy_id = window::Id::unique();
        (
            Self {
                core,
                access_args: Default::default(),
                file_choosers: Default::default(),
                screencast_args: Default::default(),
                screencast_tab_model: Default::default(),
                remote_desktop_args: Default::default(),
                wayland_helper: None,
                tx: None,
                dummy_id,
            },
            get_layer_surface(SctkLayerSurfaceSettings {
                id: dummy_id,
                layer: wlr_layer::Layer::Bottom,
                keyboard_interactivity: wlr_layer::KeyboardInteractivity::OnDemand,
                input_zone: Some(Vec::new()),
                anchor: wlr_layer::Anchor::empty(),
                output: cosmic::iced::runtime::platform_specific::wayland::layer_surface::IcedOutput::All,
                namespace: "cosmic_portal_dummy".into(),
                margin: IcedMargin::default(),
                size: Some((Some(6), Some(6))),
                exclusive_zone: -1,
                size_limits: Limits::NONE,
            }),
        )
    }

    fn view(&self) -> cosmic::Element<'_, Self::Message> {
        unimplemented!()
    }

    fn view_window(&self, id: window::Id) -> cosmic::Element<'_, Self::Message> {
        if Some(id) == self.access_args.as_ref().map(|args| args.access_id) {
            access::view(self).map(Msg::Access)
        } else if id == *screencast_dialog::SCREENCAST_ID {
            screencast_dialog::view(self).map(Msg::Screencast)
        } else if id == *remote_desktop_dialog::REMOTE_DESKTOP_ID {
            remote_desktop_dialog::view(self).map(Msg::RemoteDesktop)
        } else if self.dummy_id == id {
            widget::space::Space::new()
                .width(Length::Fill)
                .height(Length::Fill)
                .into()
        } else {
            file_chooser::view(self, id)
        }
    }

    fn update(&mut self, message: Self::Message) -> cosmic::Task<cosmic::Action<Self::Message>> {
        match message {
            Msg::Access(m) => access::update_msg(self, m),
            Msg::FileChooser(id, m) => file_chooser::update_msg(self, id, m),
            Msg::Portal(e) => match e {
                subscription::Event::Access(args) => access::update_args(self, args),
                subscription::Event::CancelAccess(handle) => access::cancel(self, handle),
                subscription::Event::FileChooser(args) => file_chooser::update_args(self, args),
                subscription::Event::CancelFileChooser(handle) => {
                    file_chooser::cancel(self, handle)
                }
                subscription::Event::Screencast(args) => screencast_dialog::update_args(self, args),
                subscription::Event::CancelScreencast(handle) => {
                    screencast_dialog::cancel(self, handle)
                }
                subscription::Event::RemoteDesktop(args) => {
                    remote_desktop_dialog::update_args(self, args).map(cosmic::Action::App)
                }
                subscription::Event::CancelRemoteDesktop(handle) => {
                    remote_desktop_dialog::cancel(self, handle).map(cosmic::Action::App)
                }
                subscription::Event::Accent(_)
                | subscription::Event::IsDark(_)
                | subscription::Event::HighContrast(_)
                | subscription::Event::InterfaceLook(_)
                | subscription::Event::InterfaceCursor(_) => cosmic::iced::Task::none(),
                subscription::Event::Init(tx) => {
                    self.tx = Some(tx);
                    Task::none()
                }
                subscription::Event::NameLost => {
                    tracing::warn!("'{}' name on bus lost. Exiting.", crate::DBUS_NAME);
                    cosmic::iced::exit()
                }
            },
            Msg::Screencast(m) => screencast_dialog::update_msg(self, m),
            Msg::RemoteDesktop(m) => {
                remote_desktop_dialog::update_msg(self, m).map(cosmic::Action::App)
            }
            // Kept only for the connection: screencast and the access dialog reach for
            // `wayland_helper`, and the first output event is where it comes from. The
            // output geometry that used to be tracked here belonged to the screenshot
            // overlay, which now lives in wmde-screenshot.
            Msg::Output(_o_event, wl_output) => {
                if self.wayland_helper.is_none()
                    && let Some(backend) = wl_output.backend().upgrade()
                {
                    let conn = Connection::from_backend(backend);
                    self.wayland_helper = Some(crate::wayland::WaylandHelper::new(conn));
                }

                cosmic::iced::Task::none()
            }
            Msg::LayerClosed(id) if id == self.dummy_id => {
                // The clipboard-owning dummy surface was closed by the compositor
                // (e.g. an output was disconnected). Re-create it so the portal
                // always retains a focusable surface to own the clipboard selection.
                tracing::warn!("Dummy layer surface was closed by compositor, re-creating it");
                self.dummy_id = window::Id::unique();
                get_layer_surface(SctkLayerSurfaceSettings {
                    id: self.dummy_id,
                    layer: wlr_layer::Layer::Bottom,
                    keyboard_interactivity: wlr_layer::KeyboardInteractivity::OnDemand,
                    input_zone: Some(Vec::new()),
                    anchor: wlr_layer::Anchor::empty(),
                    output: cosmic::iced::runtime::platform_specific::wayland::layer_surface::IcedOutput::All,
                    namespace: "cosmic_portal_dummy".into(),
                    margin: IcedMargin::default(),
                    size: Some((Some(6), Some(6))),
                    exclusive_zone: -1,
                    size_limits: Limits::NONE,
                })
            }
            Msg::LayerClosed(_) => cosmic::iced::Task::none(),
        }
    }

    #[allow(clippy::collapsible_match)]
    fn subscription(&self) -> Subscription<Self::Message> {
        let mut subscriptions = vec![event::listen_with(|e, _, _| match e {
            Event::PlatformSpecific(event::PlatformSpecific::Wayland(w_e)) => match w_e {
                event::wayland::Event::Output(o_event, wl_output) => {
                    Some(Msg::Output(o_event, wl_output))
                }
                event::wayland::Event::Layer(event::wayland::LayerEvent::Done, _surface, id) => {
                    Some(Msg::LayerClosed(id))
                }
                _ => None,
            },
            _ => None,
        })];
        if let Some(wayland_helper) = self.wayland_helper.clone() {
            subscriptions.push(subscription::portal_subscription(wayland_helper).map(Msg::Portal));
        }
        for (id, (_args, dialog)) in self.file_choosers.iter() {
            let id = *id;
            subscriptions.push(
                dialog
                    .subscription()
                    .with(id)
                    .map(|(id, x)| Msg::FileChooser(id, x)),
            );
        }
        Subscription::batch(subscriptions)
    }

    fn system_theme_mode_update(
        &mut self,
        _keys: &[&'static str],
        new_theme: &cosmic::cosmic_theme::ThemeMode,
    ) -> app::Task<Self::Message> {
        let old = self.core.system_is_dark();
        let new = new_theme.is_dark;
        if new != old
            && let Some(tx) = self.tx.clone()
        {
            tokio::spawn(async move {
                _ = tx.send(subscription::Event::IsDark(new)).await;
            });
        }
        Task::none()
    }

    fn system_theme_update(
        &mut self,
        _keys: &[&'static str],
        new_theme: &cosmic::cosmic_theme::Theme,
    ) -> cosmic::iced::Task<cosmic::Action<Self::Message>> {
        let old = self.core.system_theme().cosmic();
        let mut msgs = Vec::with_capacity(3);

        if old.accent_color() != new_theme.accent_color() {
            msgs.push(subscription::Event::Accent(new_theme.accent_color()));
        }
        if old.is_high_contrast != new_theme.is_high_contrast {
            msgs.push(subscription::Event::HighContrast(
                new_theme.is_high_contrast,
            ));
        }
        // WMDE: the theme's icon theme and fonts are org.gnome.desktop.interface keys too.
        if (old.icon_theme != new_theme.icon_theme
            || old.font.family != new_theme.font.family
            || old.mono_font.family != new_theme.mono_font.family)
            && let Some(tx) = self.tx.clone()
        {
            let icon_theme = new_theme.icon_theme.clone();
            let font_family = new_theme.font.family.clone();
            let mono_family = new_theme.mono_font.family.clone();
            tokio::spawn(async move {
                // `Look::new` runs gsettings for the font sizes.
                let look = tokio::task::spawn_blocking(move || {
                    crate::gnome_interface::Look::new(icon_theme, &font_family, &mono_family)
                })
                .await;
                if let Ok(look) = look {
                    _ = tx.send(subscription::Event::InterfaceLook(look)).await;
                }
            });
        }
        {
            if let Some(tx) = self.tx.clone() {
                tokio::spawn(async move {
                    for msg in msgs {
                        _ = tx.send(msg).await;
                    }
                });
            }
        }
        Task::none()
    }
}
