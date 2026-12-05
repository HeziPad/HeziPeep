//! The tray icon: unread badge, presence menu, open and quit.

use tauri::image::Image;
use tauri::menu::{CheckMenuItem, Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use crate::i18n::{self, Key, Lang};
use tauri::{AppHandle, Manager};

const ID: &str = "main";

/// The language of the menu and tooltip (set by `sync`).
static LANG: std::sync::Mutex<Lang> = std::sync::Mutex::new(Lang::En);

fn lang() -> Lang {
    *LANG.lock().unwrap()
}

/// Menu items that follow the settings.
pub struct Items {
    open: MenuItem<tauri::Wry>,
    quit: MenuItem<tauri::Wry>,
    available: CheckMenuItem<tauri::Wry>,
    busy: CheckMenuItem<tauri::Wry>,
    away: CheckMenuItem<tauri::Wry>,
    invisible: CheckMenuItem<tauri::Wry>,
}

pub fn show_main(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.show();
        let _ = w.unminimize();
        let _ = w.set_focus();
    }
}

fn tray(app: &AppHandle) -> Option<TrayIcon> {
    app.tray_by_id(ID)
}

/// Show or remove the tray icon to match the settings.
pub fn sync(app: &AppHandle, s: &crate::Settings, unread: u32) {
    let new_lang = i18n::lang(s);
    let lang_changed = std::mem::replace(&mut *LANG.lock().unwrap(), new_lang) != new_lang;
    if !s.tray {
        if app.remove_tray_by_id(ID).is_some() {
            log::info!("tray icon removed");
        }
        return;
    }
    if tray(app).is_none() {
        if let Err(e) = create(app) {
            log::warn!("no tray icon: {e}");
            return;
        }
        set_unread(app, unread);
    } else if lang_changed {
        set_unread(app, unread);
    }
    if let Some(items) = app.try_state::<std::sync::Mutex<Option<Items>>>() {
        if let Some(i) = items.lock().unwrap().as_ref() {
            let _ = i.available.set_checked(s.presence == "available");
            let _ = i.busy.set_checked(s.presence == "busy");
            let _ = i.away.set_checked(s.presence == "away");
            let _ = i.invisible.set_checked(s.invisible);
            if lang_changed {
                let l = new_lang;
                let _ = i.open.set_text(i18n::tr(l, Key::TrayOpen));
                let _ = i.available.set_text(i18n::tr(l, Key::TrayAvailable));
                let _ = i.busy.set_text(i18n::tr(l, Key::TrayBusy));
                let _ = i.away.set_text(i18n::tr(l, Key::TrayAway));
                let _ = i.invisible.set_text(i18n::tr(l, Key::TrayInvisible));
                let _ = i.quit.set_text(i18n::tr(l, Key::TrayQuit));
            }
        }
    }
}

fn create(app: &AppHandle) -> tauri::Result<()> {
    let l = lang();
    let open = MenuItem::with_id(app, "open", i18n::tr(l, Key::TrayOpen), true, None::<&str>)?;
    let available = CheckMenuItem::with_id(app, "available", i18n::tr(l, Key::TrayAvailable), true, false, None::<&str>)?;
    let busy = CheckMenuItem::with_id(app, "busy", i18n::tr(l, Key::TrayBusy), true, false, None::<&str>)?;
    let away = CheckMenuItem::with_id(app, "away", i18n::tr(l, Key::TrayAway), true, false, None::<&str>)?;
    let invisible = CheckMenuItem::with_id(app, "invisible", i18n::tr(l, Key::TrayInvisible), true, false, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", i18n::tr(l, Key::TrayQuit), true, None::<&str>)?;
    let sep1 = PredefinedMenuItem::separator(app)?;
    let sep2 = PredefinedMenuItem::separator(app)?;
    let menu = Menu::with_items(app, &[&open, &sep1, &available, &busy, &away, &invisible, &sep2, &quit])?;
    let mut b = TrayIconBuilder::with_id(ID)
        .menu(&menu)
        .tooltip("Peeps")
        .show_menu_on_left_click(false)
        .on_menu_event(|app, e| match e.id().as_ref() {
            "open" => show_main(app),
            "quit" => app.exit(0),
            id @ ("available" | "busy" | "away" | "invisible") => {
                let app = app.clone();
                let id = id.to_string();
                tauri::async_runtime::spawn(async move { crate::set_presence_from_tray(&app, &id) });
            }
            _ => {}
        })
        .on_tray_icon_event(|t, e| {
            if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = e {
                show_main(t.app_handle());
            }
        });
    if let Some(icon) = app.default_window_icon() {
        b = b.icon(icon.clone());
    }
    b.build(app)?;
    let items = Items { open, quit, available, busy, away, invisible };
    match app.try_state::<std::sync::Mutex<Option<Items>>>() {
        Some(m) => *m.lock().unwrap() = Some(items),
        None => {
            app.manage(std::sync::Mutex::new(Some(items)));
        }
    }
    Ok(())
}

/// Put the number of unread things on the tray icon (and in its tooltip).
pub fn set_unread(app: &AppHandle, n: u32) {
    let Some(t) = tray(app) else { return };
    let _ = t.set_tooltip(Some(match n {
        0 => "Peeps".to_string(),
        1 => i18n::tr(lang(), Key::TrayUnreadOne).to_string(),
        n => i18n::trf(lang(), Key::TrayUnreadMany, &[("n", &n.to_string())]),
    }));
    let Some(base) = app.default_window_icon() else { return };
    let icon = if n == 0 { base.clone() } else { badge(base, n) };
    let _ = t.set_icon(Some(icon));
}

/// 3×5 pixel digits and "+", one row per u8 (bits 2..0 = columns left to right).
const FONT: [[u8; 5]; 11] = [
    [7, 5, 5, 5, 7], [2, 6, 2, 2, 7], [7, 1, 7, 4, 7], [7, 1, 7, 1, 7], [5, 5, 7, 1, 1],
    [7, 4, 7, 1, 7], [7, 4, 7, 5, 7], [7, 1, 1, 1, 1], [7, 5, 7, 5, 7], [7, 5, 7, 1, 7], [0, 2, 7, 2, 0],
];

/// The icon with a red circle and the count in its top-right corner.
fn badge(base: &Image<'_>, n: u32) -> Image<'static> {
    let (w, h) = (base.width() as i32, base.height() as i32);
    let mut px = base.rgba().to_vec();
    let r = (w.min(h) as f32 * 0.3).max(4.0);
    let (cx, cy) = (w as f32 - r - 0.5, r + 0.5);
    for y in 0..h {
        for x in 0..w {
            let d = ((x as f32 + 0.5 - cx).powi(2) + (y as f32 + 0.5 - cy).powi(2)).sqrt();
            let i = ((y * w + x) * 4) as usize;
            if d <= r {
                px[i..i + 4].copy_from_slice(&[0xe5, 0x48, 0x4d, 0xff]);
            } else if d <= r + (r / 6.0).max(1.0) {
                px[i..i + 4].copy_from_slice(&[0xff, 0xff, 0xff, 0xff]);
            }
        }
    }
    let glyphs: Vec<usize> = if n > 9 { vec![9, 10] } else { vec![n as usize] };
    let cols = glyphs.len() as i32 * 4 - 1;
    let scale = ((r * 1.3) as i32 / 5).max(1).min(((r * 1.6) as i32 / cols).max(1));
    let (gw, gh) = (cols * scale, 5 * scale);
    let (ox, oy) = ((cx - gw as f32 / 2.0).round() as i32, (cy - gh as f32 / 2.0).round() as i32);
    for (k, g) in glyphs.iter().enumerate() {
        for (row, bits) in FONT[*g].iter().enumerate() {
            for col in 0..3 {
                if bits & (4 >> col) == 0 {
                    continue;
                }
                for dy in 0..scale {
                    for dx in 0..scale {
                        let x = ox + (k as i32 * 4 + col) * scale + dx;
                        let y = oy + row as i32 * scale + dy;
                        if (0..w).contains(&x) && (0..h).contains(&y) {
                            let i = ((y * w + x) * 4) as usize;
                            px[i..i + 4].copy_from_slice(&[0xff, 0xff, 0xff, 0xff]);
                        }
                    }
                }
            }
        }
    }
    Image::new_owned(px, w as u32, h as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn badge_draws_in_the_corner() {
        let base = Image::new_owned(vec![0; 64 * 64 * 4], 64, 64);
        for n in [1, 7, 12] {
            let b = badge(&base, n);
            let px = b.rgba();
            let at = |x: usize, y: usize| &px[(y * 64 + x) * 4..(y * 64 + x) * 4 + 4];
            assert_eq!(at(2, 62), &[0, 0, 0, 0], "bottom left untouched");
            // Some red and some white (the digits) near the top right.
            let corner: Vec<&[u8]> = (0..20).flat_map(|y| (44..64).map(move |x| (x, y))).map(|(x, y)| at(x, y)).collect();
            assert!(corner.iter().any(|p| *p == [0xe5, 0x48, 0x4d, 0xff]));
            assert!(corner.iter().filter(|p| **p == [0xff; 4]).count() > 10);
        }
    }
}
