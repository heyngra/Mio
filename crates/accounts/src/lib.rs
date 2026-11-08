mod account;
mod http;
mod list;
mod profile;
mod queue;
mod rules;
mod signin;
mod write;

#[cfg(test)]
mod mock;

pub use account::{Account, Accounts, Profile, Provider};
pub use http::Error;
pub use list::{Entry, Gate, List, ListStatus, pull};
pub use profile::fetch_profile;
pub use queue::{Job, Kind, Outcome, Queue, run};
pub use rules::{Change, Decision, decide};
pub use write::{Remote, Target, Writer};
pub use signin::{Poll, SIGNIN_BASE, SignIn, Started, now};
