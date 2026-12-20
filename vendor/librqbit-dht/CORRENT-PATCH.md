# Vendored librqbit-dht 9.1.0

Unmodified copy of `librqbit-dht` 9.1.0 from crates.io with one test-only change.

Up to 9.0.1 Corrent also patched `src/dht.rs` so that transient UDP receive errors
(WSAECONNRESET and friends, which Windows reports when a remote node answers with ICMP
port-unreachable) no longer terminated the DHT worker. Upstream 9.1.0 fixed this itself
(`is_datagram_error`: WSAEMSGSIZE, WSAENETRESET and WSAECONNRESET are skipped on Windows), so
that patch was dropped when rebasing onto 9.1.0.

The test-only change, in `src/lib.rs` (`CORRENT PATCH (Z2)`): `bprotocol` (the KRPC message
parser) is public and `#[doc(hidden)]`, so Corrent's Z2 fuzz target (`corrent_core::fuzz::z2_dht`,
STABILITY.md S9) can reach it. No upstream diff: it exists for Corrent's tests.

Drop this vendored copy once Corrent's fuzz target no longer needs `bprotocol`, or upstream
exposes it.
