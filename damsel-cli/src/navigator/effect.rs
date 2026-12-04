//! Events that reach the navigator and the effects it asks for.
//!
//! A front end turns input into [`Event`]s, passes them to
//! [`update`](super::reducer::update) and carries out the [`Effect`]s it
//! gets back. The answers of background workers come back as events with
//! the generation of the request they answer.

use damsel_project::nav::{FunctionCursor, NavFunction, NavString, NavXref, XrefCursor};

use super::command::Command;
use super::keymap::EditAction;
use super::state::{ListKind, ListQuery, StringKey};

/// Something that happened.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// A command, from a key, the palette, a prompt or a script.
    Command(Command),
    /// An editing step of the open text mode.
    Edit(EditAction),
    /// Text typed or pasted into the open text mode.
    Text(String),
    /// The screen is now this wide and this high, in cells.
    Resize(u16, u16),
    /// A worker answered a request.
    Response {
        /// The generation of the request.
        generation: u64,
        /// The answer.
        response: Response,
    },
    /// A worker could not answer a request.
    Failed {
        /// The generation of the request.
        generation: u64,
        /// The kind of the request.
        kind: RequestKind,
        /// What went wrong.
        error: String,
    },
}

/// The kinds of request. The newest request of each kind is the only one
/// whose answer counts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum RequestKind {
    /// Resolving an expression to a place.
    Resolve,
    /// One page of a list.
    Page(ListKind),
    /// The exact length of a list.
    Count(ListKind),
}

/// Which page of a list a request wants. `K` is the key of a row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PageAt<K> {
    /// The first rows of the list.
    First,
    /// The last rows of the list.
    Last,
    /// The rows after the row with this key.
    After(K),
    /// The rows before the row with this key.
    Before(K),
}

/// What the navigator asks a worker to do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Request {
    /// Resolve an expression (an address, a name, a sum) to a place.
    Resolve {
        /// The text of the expression.
        expression: String,
    },
    /// One page of functions.
    Functions {
        /// The filter and the order.
        query: ListQuery,
        /// Which page.
        at: PageAt<FunctionCursor>,
        /// The most rows.
        size: usize,
    },
    /// One page of strings.
    Strings {
        /// The filter and the order.
        query: ListQuery,
        /// Which page.
        at: PageAt<StringKey>,
        /// The most rows.
        size: usize,
    },
    /// One page of the cross-references to an address.
    Xrefs {
        /// The filter and the order.
        query: ListQuery,
        /// The address the references go to.
        target: u64,
        /// Which page.
        at: PageAt<XrefCursor>,
        /// The most rows.
        size: usize,
    },
    /// The exact number of rows of a list.
    Count {
        /// The list.
        list: ListKind,
        /// The filter.
        query: ListQuery,
        /// For the cross-references, the address they go to.
        target: Option<u64>,
    },
}

impl Request {
    /// The kind of the request.
    pub fn kind(&self) -> RequestKind {
        match self {
            Request::Resolve { .. } => RequestKind::Resolve,
            Request::Functions { .. } => RequestKind::Page(ListKind::Functions),
            Request::Strings { .. } => RequestKind::Page(ListKind::Strings),
            Request::Xrefs { .. } => RequestKind::Page(ListKind::Xrefs),
            Request::Count { list, .. } => RequestKind::Count(*list),
        }
    }
}

/// The rows a worker found for a page request.
///
/// What the navigator expects of the worker:
///
/// * at most as many rows as the request asked for (`size`);
/// * a full page, unless the end of the list was reached in the direction of
///   the request (`exhausted`);
/// * the rows in list order, the first one the next row after (or the last
///   one the row before) the key the request names;
/// * no row whose key the window already holds.
///
/// The navigator defends itself anyway: it keeps at most the rows asked for
/// and drops rows whose key it holds, so that a worker that breaks a rule
/// cannot make the window grow without bound or hold a key twice.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Page<T> {
    /// The rows, in list order.
    pub rows: Vec<T>,
    /// There are no more rows beyond these in the direction the request
    /// went: after them for the first page and the pages after a row, before
    /// them for the last page and the pages before a row.
    pub exhausted: bool,
}

/// A place a worker resolved an expression to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Place {
    /// The source (image) of the place.
    pub source_id: i64,
    /// The start of the containing function, if there is one.
    pub function: Option<u64>,
    /// The address.
    pub address: u64,
}

/// What a worker answers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Response {
    /// The place an expression names.
    Resolved(Place),
    /// A page of functions.
    Functions(Page<NavFunction>),
    /// A page of strings.
    Strings(Page<NavString>),
    /// A page of cross-references.
    Xrefs(Page<NavXref>),
    /// The exact length of a list.
    Count {
        /// The list.
        list: ListKind,
        /// The number of rows.
        count: u64,
    },
}

impl Response {
    /// The kind of request this answers.
    pub fn kind(&self) -> RequestKind {
        match self {
            Response::Resolved(_) => RequestKind::Resolve,
            Response::Functions(_) => RequestKind::Page(ListKind::Functions),
            Response::Strings(_) => RequestKind::Page(ListKind::Strings),
            Response::Xrefs(_) => RequestKind::Page(ListKind::Xrefs),
            Response::Count { list, .. } => RequestKind::Count(*list),
        }
    }
}

/// What the front end has to do after an event.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Effect {
    /// Start this request; its answer carries the generation.
    Request {
        /// The generation of the request.
        generation: u64,
        /// The request.
        request: Request,
    },
    /// Stop the running request of this kind, if there is one.
    Cancel(RequestKind),
    /// Put this text on the clipboard.
    CopyToClipboard(String),
    /// Leave the navigator.
    Quit,
}
