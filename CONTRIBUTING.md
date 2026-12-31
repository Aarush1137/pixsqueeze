# Contributing to pixsqueeze

Thanks for helping! Keep changes small and focused.

1. Fork, branch, make your change.
2. `cargo test` must pass; add a test for new behaviour.
3. `cargo fmt` before committing.
4. Open a pull request describing *why*, not just *what*.

Safety invariants (do not break): pixsqueeze must never destroy user data
without an explicit, separate action by the user.
