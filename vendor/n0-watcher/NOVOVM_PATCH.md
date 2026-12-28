# Address watcher lifetimes

The upstream n0-watcher 1.0.0 crate has SHA-256
`bbc618745ad0b7414b149d0517ad8b5573b2fb4d4e2717add3d2446ce1fdd826`
and source revision `ce54e84ddf34191a723fa695a7cb6bfe5d5c092a`.
The original src/lib.rs has SHA-256
`cc5081106eb746aeb316c477f00b685a1bb4b99632ad54b7d89e6f1570497895`.
Both licenses, the package manifests and README are retained.

Long-lived Iroh endpoints may keep the same address after many tasks
have gone away. Upstream scans the entire wake list on each pending poll
and retires entries only on a value change or producer shutdown.

The local change to src/lib.rs gives each polled Direct a stable allocation
as an identity. A clone subscribes independently. Repolling replaces that
listener's waker and dropping it removes the registration. The allocation
stays live through removal. Waker callbacks run outside the registry lock.
The epoch checks on both sides of registration and disconnect wakes are
preserved. The regression exercises task replacement, cancellation, moving
between tasks, live clones, change notification and producer shutdown.
