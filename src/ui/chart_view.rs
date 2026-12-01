use eframe::egui::{Rect, Response, Ui, Vec2, vec2};

pub(super) struct ChartView {
    root: Option<u32>,
    scale: f32,
    pan: Vec2,
}

impl Default for ChartView {
    fn default() -> Self {
        Self {
            root: None,
            scale: 1.0,
            pan: Vec2::ZERO,
        }
    }
}

impl ChartView {
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    pub fn interact(&mut self, ui: &Ui, rect: Rect, response: &Response, root: u32) -> Rect {
        if self.root != Some(root) {
            self.reset();
            self.root = Some(root);
        }
        if let Some(pointer) = response.hover_pos() {
            let scroll = ui.input(|input| input.smooth_scroll_delta.y);
            let next = (self.scale * (scroll * 0.006).exp()).clamp(1.0, 64.0);
            let anchor = pointer - rect.center();
            self.pan = anchor + (self.pan - anchor) * (next / self.scale);
            self.scale = next;
        }
        if response.dragged() {
            self.pan += response.drag_delta();
        }
        let limit = rect.size() * (self.scale - 1.0) * 0.5;
        self.pan = vec2(
            self.pan.x.clamp(-limit.x, limit.x),
            self.pan.y.clamp(-limit.y, limit.y),
        );
        Rect::from_center_size(rect.center() + self.pan, rect.size() * self.scale)
    }

    pub fn scale(&self) -> f32 {
        self.scale
    }
}
