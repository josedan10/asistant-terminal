//! The remote viewer: a client of the relay that watches one computer's board and sends it the few
//! commands a viewer may send. It holds a Supabase-style access token (`aal2`), which it reads
//! from a file or the environment and never from the command line, where other users' `ps`
//! could see it.

pub mod board;
pub mod login;
pub mod render;
pub mod session;
pub mod token;
pub mod url;
pub mod viewer;
