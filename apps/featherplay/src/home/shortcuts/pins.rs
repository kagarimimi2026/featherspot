use super::{Entry, HashMap, Kind, Shortcuts};

impl Shortcuts {
    /// Each pin once, with what is known of it.
    pub(super) fn rebuild_pins(&mut self, pins: &[String]) {
        let mut wanted: HashMap<_, Option<&Entry>> = pins
            .iter()
            .filter_map(|key| Some((key.split_once(':')?, None)))
            .collect();
        let stored = &mut self.stored;
        let played = self.shown.iter().chain(&stored.record.played);
        let mut albums = HashMap::new();
        for pin in stored.pinned.iter_mut().filter(|p| p.kind == Kind::Album) {
            albums.insert(pin.id.clone(), pin);
        }
        let seen = self.visits.iter().chain(&stored.recent);
        let releases = stored.library[Kind::Album as usize].iter();
        if !albums.is_empty() {
            for a in releases.chain(seen).chain(played.clone()) {
                if a.kind == Kind::Album
                    && let Some(pin) = albums.get_mut(&a.id)
                {
                    pin.single |= a.single;
                    if pin.credit().is_empty() {
                        a.credit().clone_into(&mut pin.subtitle);
                    }
                }
            }
        }
        let known = stored.pinned.iter().chain(stored.library.iter().flatten());
        for entry in known.chain(played).filter(|entry| entry.valid()) {
            if let Some(found) = wanted.get_mut(&(Entry::tag(entry.kind), entry.id.as_str())) {
                found.get_or_insert(entry);
            }
        }
        let found = pins.iter().filter_map(|key| key.split_once(':'));
        self.pins = found
            .filter_map(|key| wanted.remove(&key)?.cloned())
            .collect();
    }
}
