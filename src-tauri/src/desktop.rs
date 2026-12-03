//! Desktop integration: native notifications that open a chat when clicked, and how long the
//! user has been away from mouse and keyboard (for automatic "Away").
//!
//! Linux talks D-Bus directly (`org.freedesktop.Notifications`; idle time from GNOME's
//! `org.gnome.Mutter.IdleMonitor`, absent elsewhere = no automatic away). Windows uses toasts
//! under the installer's AppUserModelID and `GetLastInputInfo`.

use std::sync::Arc;

pub type OnClick = Arc<dyn Fn() + Send + Sync>;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Urgency {
    Normal,
    /// Incoming calls: stays until dismissed where the desktop supports it.
    Critical,
}

pub use imp::Desktop;

#[cfg(target_os = "linux")]
mod imp {
    use super::{OnClick, Urgency};
    use futures_util::StreamExt;
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};
    use tokio::sync::OnceCell;
    use zbus::Variant as Value;

    #[zbus::proxy(
        interface = "org.freedesktop.Notifications",
        default_service = "org.freedesktop.Notifications",
        default_path = "/org/freedesktop/Notifications"
    )]
    trait Notifications {
        #[allow(clippy::too_many_arguments)]
        fn notify(
            &self,
            app_name: &str,
            replaces_id: u32,
            app_icon: &str,
            summary: &str,
            body: &str,
            actions: &[&str],
            hints: HashMap<&str, Value<'_>>,
            expire_timeout: i32,
        ) -> zbus::Result<u32>;

        #[zbus(signal)]
        fn action_invoked(&self, id: u32, action_key: String) -> zbus::Result<()>;

        #[zbus(signal)]
        fn notification_closed(&self, id: u32, reason: u32) -> zbus::Result<()>;
    }

    #[zbus::proxy(
        interface = "org.gnome.Mutter.IdleMonitor",
        default_service = "org.gnome.Mutter.IdleMonitor",
        default_path = "/org/gnome/Mutter/IdleMonitor/Core"
    )]
    trait IdleMonitor {
        fn get_idletime(&self) -> zbus::Result<u64>;
    }

    #[derive(Clone, Default)]
    pub struct Desktop(Arc<Inner>);

    #[derive(Default)]
    struct Inner {
        conn: OnceCell<Option<zbus::Connection>>,
        notifications: OnceCell<Option<NotificationsProxy<'static>>>,
        clicks: Mutex<HashMap<u32, OnClick>>,
    }

    /// Notification servers may read the body as markup.
    fn escape(s: &str) -> String {
        s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
    }

    impl Desktop {
        async fn conn(&self) -> Option<zbus::Connection> {
            self.0
                .conn
                .get_or_init(|| async {
                    zbus::Connection::session().await.map_err(|e| log::warn!("no session D-Bus: {e}")).ok()
                })
                .await
                .clone()
        }

        async fn proxy(&self) -> Option<NotificationsProxy<'static>> {
            let me = self.clone();
            self.0
                .notifications
                .get_or_init(|| async move {
                    let conn = me.conn().await?;
                    let proxy = NotificationsProxy::new(&conn).await.map_err(|e| log::warn!("notifications: {e}")).ok()?;
                    // One listener for clicks on all our notifications.
                    let (p, m) = (proxy.clone(), me.clone());
                    tokio::spawn(async move {
                        let (Ok(mut clicked), Ok(mut closed)) = (p.receive_action_invoked().await, p.receive_notification_closed().await) else {
                            return;
                        };
                        loop {
                            tokio::select! {
                                Some(s) = clicked.next() => {
                                    if let Ok(a) = s.args() {
                                        let cb = m.0.clicks.lock().unwrap().remove(&a.id);
                                        if let Some(cb) = cb { cb() }
                                    }
                                }
                                Some(s) = closed.next() => {
                                    if let Ok(a) = s.args() {
                                        m.0.clicks.lock().unwrap().remove(&a.id);
                                    }
                                }
                                else => break,
                            }
                        }
                    });
                    Some(proxy)
                })
                .await
                .clone()
        }

        /// Show a notification; `on_click` runs when it is clicked. Returns false if none could be shown.
        pub async fn notify(&self, title: &str, body: &str, urgency: Urgency, on_click: Option<OnClick>) -> bool {
            let Some(p) = self.proxy().await else { return false };
            let mut hints: HashMap<&str, Value<'_>> = HashMap::new();
            hints.insert("desktop-entry", Value::from("HeziPeep"));
            hints.insert("urgency", Value::from(if urgency == Urgency::Critical { 2u8 } else { 1u8 }));
            hints.insert("category", Value::from(if urgency == Urgency::Critical { "call.incoming" } else { "im.received" }));
            let actions: &[&str] = if on_click.is_some() { &["default", "Open"] } else { &[] };
            match p.notify("HeziPeep", 0, "hezipeep", title, &escape(body), actions, hints, -1).await {
                Ok(id) => {
                    if let Some(cb) = on_click {
                        let mut clicks = self.0.clicks.lock().unwrap();
                        // Servers that never send "closed" must not make this grow forever.
                        if clicks.len() > 200 {
                            clicks.clear();
                        }
                        clicks.insert(id, cb);
                    }
                    true
                }
                Err(e) => {
                    log::warn!("notification failed: {e}");
                    false
                }
            }
        }

        /// Seconds since the last mouse or keyboard input, if the desktop tells us.
        pub async fn idle_secs(&self) -> Option<u64> {
            let conn = self.conn().await?;
            let p = IdleMonitorProxy::new(&conn).await.ok()?;
            p.get_idletime().await.ok().map(|ms| ms / 1000)
        }
    }
}

#[cfg(windows)]
mod imp {
    use super::{OnClick, Urgency};

    const APP_ID: &str = "com.hezipeep.app";

    #[derive(Clone, Default)]
    pub struct Desktop;

    impl Desktop {
        pub async fn notify(&self, title: &str, body: &str, urgency: Urgency, on_click: Option<OnClick>) -> bool {
            let (title, body) = (title.to_string(), body.to_string());
            // WinRT calls block briefly; keep them off the async workers.
            tokio::task::spawn_blocking(move || {
                use tauri_winrt_notification::{Duration, Sound, Toast};
                let mut t = Toast::new(APP_ID).title(&title).text1(&body).sound(Some(Sound::Default));
                if urgency == Urgency::Critical {
                    t = t.duration(Duration::Long).sound(Some(Sound::IM));
                }
                if let Some(cb) = on_click {
                    t = t.on_activated(move |_| -> tauri_winrt_notification::Result<()> {
                        cb();
                        Ok(())
                    });
                }
                t.show().map_err(|e| log::warn!("notification failed: {e}")).is_ok()
            })
            .await
            .unwrap_or(false)
        }

        pub async fn idle_secs(&self) -> Option<u64> {
            use windows::Win32::System::SystemInformation::GetTickCount;
            use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
            let mut info = LASTINPUTINFO { cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32, dwTime: 0 };
            unsafe {
                if !GetLastInputInfo(&mut info).as_bool() {
                    return None;
                }
                // Both wrap after 49 days; wrapping_sub handles that.
                Some(GetTickCount().wrapping_sub(info.dwTime) as u64 / 1000)
            }
        }
    }
}

#[cfg(not(any(target_os = "linux", windows)))]
mod imp {
    use super::{OnClick, Urgency};

    #[derive(Clone, Default)]
    pub struct Desktop;

    impl Desktop {
        pub async fn notify(&self, _title: &str, _body: &str, _urgency: Urgency, _on_click: Option<OnClick>) -> bool {
            false
        }
        pub async fn idle_secs(&self) -> Option<u64> {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Shows a real notification and prints the idle time: `cargo test real_desktop -- --ignored --nocapture`.
    #[tokio::test]
    #[ignore]
    async fn real_desktop() {
        let d = Desktop::default();
        println!("idle: {:?} s", d.idle_secs().await);
        let shown = d.notify("HeziPeep test", "Dana: <b>not bold</b> & fine", Urgency::Normal, Some(Arc::new(|| println!("clicked")))).await;
        println!("shown: {shown}");
        assert!(shown);
    }
}
