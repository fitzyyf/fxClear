use std::collections::HashMap;

use cpui::Bitmap;

pub struct IconCache {
    map: HashMap<String, Option<Bitmap>>,
}

impl IconCache {
    pub fn new() -> Self {
        Self { map: HashMap::new() }
    }

    /// 懒加载并缓存 64x64 图标；只在 .app 路径调用 AppKit
    pub fn get(&mut self, path: &str) -> Option<Bitmap> {
        if !path.ends_with(".app") {
            return None;
        }
        if let Some(v) = self.map.get(path) {
            return v.clone();
        }
        if self.map.len() > 300 {
            self.map.clear();
        }
        let bmp = fxcore::macos::app_icon_rgba(path)
            .and_then(|(w, h, rgba)| Bitmap::from_rgba(w, h, rgba));
        self.map.insert(path.to_string(), bmp.clone());
        bmp
    }
}
