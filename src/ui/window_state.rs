use crate::settings::AppSettings;

/// Where eframe keeps the window's place and size, beside `settings.json`.
pub const WINDOW_FILENAME: &str = "window.ron";

/// eframe 0.29 stores the window under this key; the value is copied whole, never read.
const EFRAME_WINDOW_KEY: &str = "window";

/// eframe saves the window as it is, so closed maximized it returns screen-sized and closed minimized as a speck; this keeps the last normal one and the maximized state.
pub struct WindowState {
    maximized: bool,
    minimized: bool,
    normal: Option<String>,
}

impl WindowState {
    /// egui-winit places a new window after creating it, which un-maximizes it, so the window is maximized on its first frame.
    pub fn restore(cc: &eframe::CreationContext<'_>, maximized: bool) -> Self {
        if maximized {
            cc.egui_ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(true));
        }
        Self::new(cc.storage, maximized)
    }

    fn new(storage: Option<&dyn eframe::Storage>, maximized: bool) -> Self {
        let normal = storage.and_then(|s| s.get_string(EFRAME_WINDOW_KEY)).filter(|s| !s.is_empty());
        Self { maximized, minimized: false, normal }
    }

    pub fn track(&mut self, ctx: &egui::Context) {
        let (minimized, maximized) = ctx.input(|i| (i.viewport().minimized, i.viewport().maximized));
        self.minimized = minimized.unwrap_or(false);
        if !self.minimized {
            self.maximized = maximized.unwrap_or(self.maximized);
        }
    }

    pub fn save(&mut self, storage: &mut dyn eframe::Storage) {
        self.keep_normal_window(storage);
        let mut settings = AppSettings::load();
        if settings.window_maximized != self.maximized {
            settings.window_maximized = self.maximized;
            settings.save();
        }
    }

    /// An empty value makes eframe fall back to the default size on the next start.
    fn keep_normal_window(&mut self, storage: &mut dyn eframe::Storage) {
        if self.maximized || self.minimized {
            storage.set_string(EFRAME_WINDOW_KEY, self.normal.clone().unwrap_or_default());
        } else {
            self.normal = storage.get_string(EFRAME_WINDOW_KEY).filter(|s| !s.is_empty());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{WindowState, EFRAME_WINDOW_KEY};
    use std::collections::HashMap;

    #[derive(Default)]
    struct Memory(HashMap<String, String>);

    impl eframe::Storage for Memory {
        fn get_string(&self, key: &str) -> Option<String> {
            self.0.get(key).cloned()
        }
        fn set_string(&mut self, key: &str, value: String) {
            self.0.insert(key.to_owned(), value);
        }
        fn flush(&mut self) {}
    }

    fn saved_by_eframe(storage: &mut Memory, window: &str) {
        eframe::Storage::set_string(storage, EFRAME_WINDOW_KEY, window.to_owned());
    }

    #[test]
    fn a_maximized_window_keeps_the_place_it_had_as_a_normal_window() {
        let mut storage = Memory::default();
        let mut state = WindowState::new(None, false);
        saved_by_eframe(&mut storage, "normal");
        state.keep_normal_window(&mut storage);
        state.maximized = true;
        saved_by_eframe(&mut storage, "the whole screen");
        state.keep_normal_window(&mut storage);
        assert_eq!(storage.0[EFRAME_WINDOW_KEY], "normal");
    }

    #[test]
    fn a_window_that_started_maximized_keeps_the_last_run_s_normal_place() {
        let mut storage = Memory::default();
        saved_by_eframe(&mut storage, "last run");
        let mut state = WindowState::new(Some(&storage), true);
        saved_by_eframe(&mut storage, "the whole screen");
        state.keep_normal_window(&mut storage);
        assert_eq!(storage.0[EFRAME_WINDOW_KEY], "last run");
    }

    #[test]
    fn a_window_minimized_before_its_first_save_falls_back_to_the_default() {
        let mut storage = Memory::default();
        let mut state = WindowState::new(None, false);
        state.minimized = true;
        saved_by_eframe(&mut storage, "off screen");
        state.keep_normal_window(&mut storage);
        assert_eq!(storage.0[EFRAME_WINDOW_KEY], "");
    }
}
