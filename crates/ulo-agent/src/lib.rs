//! How AI agents on the same computer reach the app.
//!
//! An agent speaks MCP, the Model Context Protocol, with a helper it starts:
//! the app's own program with the argument `mcp` ([`run_helper`]). The helper
//! passes every tool call on to the running app ([`Server`]) through a
//! private channel of the operating system: a named pipe on Windows and a
//! Unix socket on macOS, never the network.
//!
//! Nothing the helper says is trusted, because anybody can write a program
//! that speaks like it. Whoever connects has to prove that it has a key the
//! user has handed out ([`key`]), and what a call may do is decided in the
//! app ([`ulo_core::agent`]).
//!
//! | Module | What it does |
//! |---|---|
//! | [`key`] | Keys, and the proof of having one without sending it |
//! | [`tools`] | What agents can ask for, and what it means for the engine |
//! | `wire` | The messages between helper and app |
//! | `endpoint` | The private channel |
//! | `server` | The app's side |
//! | `helper` | The agent's side |

mod endpoint;
mod helper;
pub mod key;
mod server;
#[cfg(test)]
mod tests;
pub mod tools;
mod wire;

pub use helper::{run_helper, serve_helper};
pub use server::{Agents, Cancel, Server};
pub use tokio_util::sync::CancellationToken;
pub use wire::Reply;
