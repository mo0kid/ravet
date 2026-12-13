//! The editor-protocol side of a product's web editor, independent of the web
//! view that shows it: the desktop web views ([`crate::editor_host`]) and the
//! Android runner's `WebView` both feed it the page's messages and poll it
//! for messages to the page.
//!
//! It speaks the [editor protocol](crate::editor): it sends `info` and
//! snapshots of the parameter cache, and turns the page's edits into
//! [`Edit`]s on the export's [`EditQueue`], writing values to the cache.
// Builds without a web view (CLAP or the native table without `editor`) do
// not use it.
#![cfg_attr(not(any(feature = "editor", feature = "android")), allow(dead_code))]
use crate::{
    ResolvedProduct,
    editor::{self, EditorMessage, Gestures},
    export::{Edit, EditQueue, EditorSession, ParameterCache},
};
use std::collections::VecDeque;

/// What an editor needs from its export.
pub(crate) trait EditorTarget {
    fn product(&self) -> &ResolvedProduct<'static>;
    fn parameters(&self) -> &ParameterCache;
    fn edit_queue(&self) -> &EditQueue;
    /// The product channel for a newly loaded page.
    fn editor_session(&self) -> Option<Box<dyn EditorSession>>;
    /// `edits` were queued and their values written to the cache.
    fn queued(&self, edits: &[Edit]);
}

/// Main-thread bridge between an editor page and the export.
pub(crate) struct Bridge<T: EditorTarget> {
    target: T,
    /// The product channel of the loaded page.
    session: Option<Box<dyn EditorSession>>,
    gestures: Gestures,
    /// Messages waiting for delivery before the next snapshot.
    outgoing: VecDeque<String>,
    /// The page has sent `ready`.
    ready: bool,
    values: Vec<f32>,
    sequence: u64,
    snapshot: Option<String>,
}

impl<T: EditorTarget> Bridge<T> {
    pub(crate) fn new(target: T) -> Self {
        let parameters = target.parameters().len();
        let gestures = Gestures::new(target.product());
        Self {
            target,
            session: None,
            gestures,
            outgoing: VecDeque::new(),
            ready: false,
            values: vec![f32::NAN; parameters],
            sequence: 0,
            snapshot: None,
        }
    }
    /// Queue edits for the host, writing their values to the cache. All or nothing.
    fn queue(&self, edits: &[Edit]) -> bool {
        if !self.target.edit_queue().push(edits) {
            return false;
        }
        for edit in edits {
            if let Edit::Value(index, value) = *edit {
                self.target.parameters().set(index, value);
            }
        }
        self.target.queued(edits);
        true
    }
    fn handle(&mut self, message: EditorMessage) {
        if self.gestures.apply(&message).is_err() {
            return;
        }
        match message {
            EditorMessage::Ready => {
                self.ready = true;
                self.snapshot = None;
                // A (re)loaded page starts a new session, which sends it everything.
                self.session = self.target.editor_session();
                let info = editor::info(self.target.product());
                if info.len() <= editor::MAXIMUM_INCOMING_BYTES {
                    self.outgoing.push_back(info);
                }
            }
            EditorMessage::Begin { index } => {
                if !self.queue(&[Edit::Begin(index)]) {
                    // Keep gestures balanced with what the host will see.
                    let _ = self.gestures.apply(&EditorMessage::End { index });
                }
            }
            EditorMessage::Set { index, value } => {
                self.queue(&[Edit::Value(index, value)]);
            }
            EditorMessage::End { index } => {
                // End must reach the host; retry on the next message if full.
                if !self.queue(&[Edit::End(index)]) {
                    let _ = self.gestures.apply(&EditorMessage::Begin { index });
                }
            }
            EditorMessage::Commit { index, value } => {
                self.queue(&[
                    Edit::Begin(index),
                    Edit::Value(index, value),
                    Edit::End(index),
                ]);
            }
            EditorMessage::Product(data) => {
                if let Some(reply) = self.session.as_mut().and_then(|s| s.message(&data)) {
                    self.outgoing.push_back(editor::product_message(&reply));
                }
            }
        }
    }
}

impl<T: EditorTarget> Bridge<T> {
    /// Apply one message from the page (invalid messages are ignored).
    pub(crate) fn message(&mut self, json: &str) {
        if let Ok(message) = editor::parse(self.target.product(), json) {
            self.handle(message);
        }
    }
    /// The next message for the page, if any: queued replies first, then a
    /// snapshot when parameters changed, then product updates.
    pub(crate) fn snapshot(&mut self) -> Option<String> {
        if !self.ready {
            return None;
        }
        if let Some(message) = self.outgoing.pop_front() {
            return Some(message);
        }
        let parameters = self.target.parameters();
        let changed = (0..parameters.len())
            .any(|index| parameters.get(index).to_bits() != self.values[index].to_bits());
        // One message per poll: parameter changes first, then product updates.
        if !changed
            && self.snapshot.is_some()
            && let Some(update) = self.session.as_mut().and_then(|s| s.update())
        {
            return Some(editor::product_message(&update));
        }
        if changed || self.snapshot.is_none() {
            parameters.read_into(&mut self.values);
            self.sequence += 1;
            self.snapshot = Some(editor::snapshot(
                self.target.product(),
                self.sequence,
                &self.values,
                None,
                None,
            ));
        }
        self.snapshot.clone()
    }
}

impl<T: EditorTarget> Drop for Bridge<T> {
    fn drop(&mut self) {
        // Close gestures the page left open, so the host sees every end.
        let ends: Vec<Edit> = self
            .gestures
            .close_all()
            .into_iter()
            .map(Edit::End)
            .collect();
        if !ends.is_empty() {
            self.queue(&ends);
        }
    }
}
