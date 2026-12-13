use super::*;

type FillChunk = dyn Fn(&Rc<Window>, usize, &gtk::Box);
// Keep the outer scroll view (including its toolbar and footer) in charge of
// scrolling. Reserve space for distant chunks, remembering their measured size.
pub(super) struct Viewport {
    chunks: Vec<gtk::Box>,
    fill: Box<FillChunk>,
}

impl Window {
    pub(super) fn watch_viewport(self: &Rc<Self>) {
        let adjustment = self.scroll.vadjustment();
        let weak = Rc::downgrade(self);
        adjustment.connect_value_changed(move |_| {
            if let Some(this) = weak.upgrade() {
                this.queue_viewport();
            }
        });
        let weak = Rc::downgrade(self);
        adjustment.connect_changed(move |_| {
            if let Some(this) = weak.upgrade() {
                this.queue_viewport();
            }
        });
    }

    fn queue_viewport(self: &Rc<Self>) {
        if self.viewport.borrow().is_none() || self.viewport_pending.replace(true) {
            return;
        }
        let weak = Rc::downgrade(self);
        glib::idle_add_local_once(move || {
            let Some(this) = weak.upgrade() else { return };
            this.viewport_pending.set(false);
            let viewport = this.viewport.borrow();
            let Some(viewport) = viewport.as_ref() else {
                return;
            };
            let height = this.scroll.height() as f32;
            if height <= 0.0 {
                return;
            }
            for (index, chunk) in viewport.chunks.iter().enumerate() {
                let Some(bounds) = chunk.compute_bounds(&this.body) else {
                    continue;
                };
                if bounds.height() <= 0.0 {
                    continue;
                }
                let top = bounds.y() - this.scroll.vadjustment().value() as f32;
                let near = top < height * 2.0 && top + bounds.height() > -height;
                if near && chunk.first_child().is_none() {
                    chunk.set_height_request(-1);
                    (viewport.fill)(&this, index, chunk);
                } else if !near && chunk.first_child().is_some() && chunk.focus_child().is_none() {
                    chunk.set_height_request(chunk.height());
                    while let Some(child) = chunk.first_child() {
                        chunk.remove(&child);
                    }
                }
            }
        });
    }

    pub(super) fn windowed_rows<T: 'static>(
        self: &Rc<Self>,
        list: &gtk::Box,
        items: Vec<T>,
        height: i32,
        build: impl Fn(&Rc<Self>, &T) -> gtk::Box + 'static,
    ) {
        const BATCH: usize = 16;
        if items.len() <= BATCH {
            for item in &items {
                list.append(&build(self, item));
            }
            return;
        }
        let mut chunks = Vec::new();
        for batch in items.chunks(BATCH) {
            let chunk = gtk::Box::new(gtk::Orientation::Vertical, 0);
            if chunks.is_empty() {
                for item in batch {
                    chunk.append(&build(self, item));
                }
            } else {
                chunk.set_height_request(height * batch.len() as i32);
            }
            list.append(&chunk);
            chunks.push(chunk);
        }
        self.viewport.replace(Some(Viewport {
            chunks,
            fill: Box::new(move |this, index, chunk| {
                for item in items.iter().skip(index * BATCH).take(BATCH) {
                    chunk.append(&build(this, item));
                }
            }),
        }));
        self.queue_viewport();
    }
}
