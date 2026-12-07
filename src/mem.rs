//! glibc's malloc, tuned for a long-running app with many mostly idle threads (PTY readers, D-Bus, the GPU driver's).
//! By default every thread that allocates gets an arena of its own and keeps what it once used: 11 arenas held ~10 MB
//! with ~1 MB in use. Two arenas shared by all threads, and the free memory given back to the system now and then.
//! (Elsewhere: nothing to do.)

/// Before any thread starts.
pub fn tune() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    // Safety: a plain setting, made before any other thread exists
    unsafe {
        libc::mallopt(libc::M_ARENA_MAX, 2);
    }
}

/// Gives the heap's free pages back to the system, those between blocks still in use too (not only at the heap's
/// end, which malloc does by itself). Well under a millisecond; once a minute, and when the window goes.
pub fn give_back() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    // Safety: no preconditions
    unsafe {
        libc::malloc_trim(0);
    }
}
