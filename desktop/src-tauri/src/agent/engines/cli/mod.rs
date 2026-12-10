//! One Claude Code chat turn as a child process (the process half of the
//! web's `services/agent/engines`: `claude.py`, `claude_stream.py`,
//! `procs.py` and the spawn part of `run.py`).
//!
//! - `folder`: the private run folder a turn lives in and the scratch root
//!   above it, which no project marker may sit over.
//! - `launch`: the arguments, the environment and the three files a turn is
//!   started with.
//! - `process`: the child, its bounded stdout reader, its stderr drain and
//!   the kill of its whole process tree.
//! - `stream`: Claude Code's stream-json lines as the Agent's frames, with
//!   the launch check and the tripwire that stop a turn that leaves HyperTrade's
//!   own tools.

pub(crate) mod folder;
pub(crate) mod launch;
pub(crate) mod process;
pub(crate) mod stream;

#[cfg(test)]
mod tests;
