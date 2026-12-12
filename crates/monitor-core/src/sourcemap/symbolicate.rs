//! Symbolication: the original file, line, column and source lines of each
//! minified JavaScript frame of an event, found through its debug id, or,
//! for a frame no `debug_meta` image names, through the event's release and
//! the frame's file (Sentry developer documentation, "Symbolicator", the
//! artifact lookup by debug id or else by file URL, release and dist).
//!
//! Nothing is replaced: every frame keeps its raw location, so an event
//! whose map is missing, broken or does not cover a position still shows
//! the trace it arrived with. Each frame says what happened ([`Outcome`]).
//!
//! After symbolication a frame is the application's own code unless its
//! original source has a `node_modules` path segment or is in the map's
//! ignore list (`ignoreList`, else `x_google_ignoreList`). Frames that were
//! not symbolicated keep the `in_app` the SDK sent.

use std::collections::HashMap;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use super::{DebugId, DebugImages, SourceMap, SourceMapError, MAX_CONTEXT_LINE, MAX_IMAGES};
use crate::envelope::{Event, Frame};

/// Where the caller keeps maps, for example the hub's store. A closure
/// `FnMut(&DebugId) -> Result<Option<Arc<SourceMap>>, SourceMapError>` is
/// one that finds maps by debug id only.
pub trait MapStore {
    /// The map stored for `id`: `Ok(None)` when there is none, `Err` when
    /// what is stored does not parse. Called at most once per id and event.
    fn source_map(&mut self, id: &DebugId) -> Result<Option<Arc<SourceMap>>, SourceMapError>;

    /// The map for a frame no image names, by the frame's `abs_path` (else
    /// its `filename`) within the release of the event being symbolicated,
    /// which the store knows. Called at most once per path and event, for
    /// at most [`MAX_IMAGES`] paths. None by default.
    fn source_map_for_file(
        &mut self,
        path: &str,
    ) -> Result<Option<Arc<SourceMap>>, SourceMapError> {
        let _ = path;
        Ok(None)
    }
}

impl<F> MapStore for F
where
    F: FnMut(&DebugId) -> Result<Option<Arc<SourceMap>>, SourceMapError>,
{
    fn source_map(&mut self, id: &DebugId) -> Result<Option<Arc<SourceMap>>, SourceMapError> {
        self(id)
    }
}

/// What symbolication did with one frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// The original location was found.
    Symbolicated,
    /// No `debug_meta` image names the frame's file and no map was found
    /// for it by release and file (also every frame of a platform other
    /// than JavaScript).
    NoDebugId,
    /// The id is known but no map is stored for it.
    MapMissing,
    /// The stored map does not parse.
    MapMalformed(SourceMapError),
    /// The frame has no line or column, or the map has no original position
    /// for it.
    PositionNotFound,
}

/// The original location of a frame. Line and column count from 1, as in
/// Sentry frames. Stored on the frame as [`Frame::original`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Original {
    /// The source file with `sourceRoot` applied, cut to 1024 bytes; `None`
    /// when the map's entry is `null`.
    pub source: Option<String>,
    /// Original line, from 1.
    pub lineno: u32,
    /// Original column, from 1.
    pub colno: u32,
    /// The name the map gives the position: the identifier there, which is
    /// not always the enclosing function.
    pub name: Option<String>,
    /// The original line, when the map carries the source text.
    pub context_line: Option<String>,
    /// Lines before, the nearest last.
    pub pre_context: Vec<String>,
    /// Lines after.
    pub post_context: Vec<String>,
    /// False under `node_modules` or in the ignore list.
    pub in_app: bool,
}

/// One frame with its raw and, when found, original location.
#[derive(Debug, Clone, PartialEq)]
pub struct SymbolicatedFrame {
    /// The frame as the SDK sent it, unchanged.
    pub raw: Frame,
    /// The debug id of its file, when an image names it.
    pub debug_id: Option<DebugId>,
    /// What happened.
    pub outcome: Outcome,
    /// The original location, only with [`Outcome::Symbolicated`].
    pub original: Option<Original>,
}

impl SymbolicatedFrame {
    /// The frame grouping should hash: the original location when there is
    /// one, else the raw frame. The minified `module` and `function` are
    /// left out of an original frame, because bundlers rename them on every
    /// build; the original file and source line stand for it instead.
    pub fn for_grouping(&self) -> Frame {
        let Some(original) = &self.original else {
            return self.raw.clone();
        };
        Frame {
            filename: original.source.clone(),
            abs_path: original.source.clone(),
            module: None,
            function: None,
            lineno: Some(original.lineno),
            colno: Some(original.colno),
            in_app: Some(original.in_app),
            context_line: original.context_line.clone(),
            pre_context: original.pre_context.clone(),
            post_context: original.post_context.clone(),
            vars: self.raw.vars.clone(),
            original: None,
        }
    }
}

/// The frames of an event after symbolication, in the event's order.
#[derive(Debug, Clone, PartialEq)]
pub struct SymbolicatedEvent {
    /// One list per exception of `Event::exceptions`.
    pub exceptions: Vec<Vec<SymbolicatedFrame>>,
    /// The frames of `Event::stacktrace`.
    pub stacktrace: Vec<SymbolicatedFrame>,
}

impl SymbolicatedEvent {
    /// Whether at least one frame was symbolicated.
    pub fn any_symbolicated(&self) -> bool {
        self.exceptions
            .iter()
            .flatten()
            .chain(&self.stacktrace)
            .any(|frame| frame.outcome == Outcome::Symbolicated)
    }

    /// A copy of `event` (the one this was made from) whose frames are
    /// [`SymbolicatedFrame::for_grouping`], for
    /// [`crate::grouping::group`]. Everything else is unchanged.
    pub fn for_grouping(&self, event: &Event) -> Event {
        let mut out = event.clone();
        for (exception, frames) in out.exceptions.iter_mut().zip(&self.exceptions) {
            exception.frames = frames.iter().map(SymbolicatedFrame::for_grouping).collect();
        }
        if !self.stacktrace.is_empty() {
            out.stacktrace = self
                .stacktrace
                .iter()
                .map(SymbolicatedFrame::for_grouping)
                .collect();
        }
        out
    }

    /// Writes the original location of every symbolicated frame into
    /// `event` (the one this was made from) as [`Frame::original`], for
    /// storing; the raw fields stay as they are.
    pub fn apply_to(&self, event: &mut Event) {
        let lists = event
            .exceptions
            .iter_mut()
            .map(|exception| &mut exception.frames)
            .zip(&self.exceptions)
            .chain([(&mut event.stacktrace, &self.stacktrace)]);
        for (frames, symbolicated) in lists {
            for (frame, done) in frames.iter_mut().zip(symbolicated) {
                frame.original = done.original.clone().map(Box::new);
            }
        }
    }
}

/// Symbolicates every frame of `event`: each exception's trace and the
/// event's own, through its `debug_meta` images ([`Event::debug_images`]).
/// Never fails: a frame that cannot be symbolicated keeps its raw location
/// and says why.
pub fn symbolicate_event(event: &Event, store: &mut impl MapStore) -> SymbolicatedEvent {
    let images = &event.debug_images;
    let mut cache = Cache::new(store);
    SymbolicatedEvent {
        exceptions: event
            .exceptions
            .iter()
            .map(|exception| frames(&exception.frames, images, &mut cache))
            .collect(),
        stacktrace: frames(&event.stacktrace, images, &mut cache),
    }
}

/// Symbolicates one list of frames; see [`symbolicate_event`].
pub fn symbolicate_frames(
    frames_in: &[Frame],
    images: &DebugImages,
    store: &mut impl MapStore,
) -> Vec<SymbolicatedFrame> {
    frames(frames_in, images, &mut Cache::new(store))
}

type Fetched = Result<Option<Arc<SourceMap>>, SourceMapError>;

/// Maps fetched for one event, so each id and each path is asked for once:
/// at most one entry per image, and at most `MAX_IMAGES` paths, so at most
/// twice `MAX_IMAGES` calls to the store.
struct Cache<'a, S: MapStore> {
    store: &'a mut S,
    maps: HashMap<DebugId, Fetched>,
    files: HashMap<String, Fetched>,
}

impl<'a, S: MapStore> Cache<'a, S> {
    fn new(store: &'a mut S) -> Self {
        Self {
            store,
            maps: HashMap::new(),
            files: HashMap::new(),
        }
    }

    fn get(&mut self, id: DebugId) -> Fetched {
        if let Some(found) = self.maps.get(&id) {
            return found.clone();
        }
        let fetched = self.store.source_map(&id);
        self.maps.insert(id, fetched.clone());
        fetched
    }

    fn by_file(&mut self, path: &str) -> Fetched {
        if let Some(found) = self.files.get(path) {
            return found.clone();
        }
        if self.files.len() >= MAX_IMAGES {
            return Ok(None);
        }
        let fetched = self.store.source_map_for_file(path);
        self.files.insert(path.to_owned(), fetched.clone());
        fetched
    }
}

fn frames<S: MapStore>(
    list: &[Frame],
    images: &DebugImages,
    cache: &mut Cache<'_, S>,
) -> Vec<SymbolicatedFrame> {
    list.iter().map(|raw| frame(raw, images, cache)).collect()
}

fn frame<S: MapStore>(
    raw: &Frame,
    images: &DebugImages,
    cache: &mut Cache<'_, S>,
) -> SymbolicatedFrame {
    let done = |debug_id, outcome, original| SymbolicatedFrame {
        raw: raw.clone(),
        debug_id,
        outcome,
        original,
    };
    let Some(id) = images.for_frame(raw) else {
        // No debug id: the release and the frame's file, when the store
        // knows a map for them. Without one the frame stays unnamed.
        let Some(path) = raw.abs_path.as_deref().or(raw.filename.as_deref()) else {
            return done(None, Outcome::NoDebugId, None);
        };
        return match cache.by_file(path) {
            Ok(Some(map)) => match original(raw, &map) {
                Some(original) => done(None, Outcome::Symbolicated, Some(original)),
                None => done(None, Outcome::PositionNotFound, None),
            },
            Ok(None) => done(None, Outcome::NoDebugId, None),
            Err(error) => done(None, Outcome::MapMalformed(error), None),
        };
    };
    let map = match cache.get(id) {
        Ok(Some(map)) => map,
        Ok(None) => return done(Some(id), Outcome::MapMissing, None),
        Err(error) => return done(Some(id), Outcome::MapMalformed(error), None),
    };
    match original(raw, &map) {
        Some(original) => done(Some(id), Outcome::Symbolicated, Some(original)),
        None => done(Some(id), Outcome::PositionNotFound, None),
    }
}

/// The original location of `raw` in `map`; Sentry's 1-based line and
/// column become the map's 0-based ones and back.
fn original(raw: &Frame, map: &SourceMap) -> Option<Original> {
    let line = raw.lineno?.checked_sub(1)?;
    let column = raw.colno?.checked_sub(1)?;
    let token = map.lookup(line, column)?;
    let context = map.source_context(token.source_index, token.line);
    let in_app = !map.is_ignored(token.source_index) && !token.source.is_some_and(in_node_modules);
    let (pre_context, context_line, post_context) = match context {
        Some(context) => (context.pre, Some(context.line), context.post),
        None => (Vec::new(), None, Vec::new()),
    };
    Some(Original {
        source: token.source.map(cut),
        lineno: token.line.saturating_add(1),
        colno: token.column.saturating_add(1),
        name: token.name.map(cut),
        context_line,
        pre_context,
        post_context,
        in_app,
    })
}

/// Whether a path has a `node_modules` segment, with `/` or `\`.
fn in_node_modules(path: &str) -> bool {
    path.split(['/', '\\']).any(|part| part == "node_modules")
}

/// `text` cut to [`MAX_CONTEXT_LINE`] bytes on a character boundary.
fn cut(text: &str) -> String {
    let mut end = MAX_CONTEXT_LINE.min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text.get(..end).unwrap_or_default().to_owned()
}
