#[derive(Default)]
pub(super) struct Drag {
    pub(super) armed: bool,
    last: Option<(i32, i32)>,
    pub(super) pending: Option<(i32, i32)>,
}

impl Drag {
    pub(super) fn observe(&mut self, [x, y, w, h]: [f32; 4], scale: f32) -> bool {
        let px = |n: f32| (n * scale).round() as i32;
        let point = (px(x).saturating_add(px(w) / 2), px(y).saturating_add(px(h)));
        let before = self.last.replace(point);
        // A click without travel can be followed by a line wrapping. The
        // panel's top changes then, but its bottom centre stays put.
        if !self.armed || before.is_none_or(|last| last == point) {
            return false;
        }
        self.pending = Some(point);
        true
    }
}
