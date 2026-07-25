//! Print the location of a worker's Git-backed world knowledge repository.
//! Everything after discovery uses the normal Git CLI.

use crate::util::BErr;

/// Print the path, creating the repo if this room has none.
///
/// Knowledge is lazy: a channel is not born with a repository, because most
/// rooms never write world-facts and a bare repo per room is a maintenance
/// cost with no isolation value. Asking where it lives is the act that
/// decides this room wants one.
pub fn run(worker: &str) -> Result<(), BErr> {
    crate::worker::require_worker(worker)?;
    let path = crate::worker::knowledge::repo_path(worker)?;
    if !path.is_dir() {
        crate::worker::knowledge::initialize(worker)?;
        eprintln!("initialized a knowledge repo for {worker}");
    }
    println!("{}", path.display());
    Ok(())
}
