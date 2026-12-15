//! The Syntax feature: resources, incremental parsing, the parser service and
//! the NSH editor highlighter.
//!
//! [`registry`] owns the grammar/theme inventory and diagnostics,
//! [`bundled`] embeds the production resources, [`parsing`] exposes
//! incremental parsing over a shared UTF-8 [`parsing::SourceText`] with LF byte
//! offsets, and [`highlight`] projects accepted scopes through an accepted
//! theme. [`service`] is the one owner of the accepted registry and every parser
//! checkpoint, on its own worker thread: a [`service::SyntaxBinding`] carries one
//! source and fences publications by binding, source, language, edit revision
//! and grammar allocation. [`editor`] adapts a binding to NSH's
//! `EditorHighlighter`; it never parses on the engine thread. The client starts
//! the one service; the Files editor follows its accepted catalog, registers
//! the highlighter per grammar generation and detects document languages.

mod bundled;
pub mod editor;
pub mod highlight;
pub mod parsing;
pub mod preview;
pub mod registry;
pub mod service;
